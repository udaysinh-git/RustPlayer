//! Objects, classes and property access.

use std::any::Any;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Instant;

use rp_core::meter;

use crate::abc::{self, Abc, Namespaces, Trait, TraitKind};
use crate::builtins::xml;
use crate::value::{HashMap, Key, Obj, Str, Table, Value};

pub enum Throw {
    /// A script error that scripts can catch.
    Value(Value),
    /// Stops the whole movie.
    Fatal(String),
}

pub type Res<T> = Result<T, Throw>;
pub type NativeFn = fn(&mut Vm, &Value, &[Value]) -> Res<Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ns(pub u32);

pub const PUBLIC: Ns = Ns(0);
pub const AS3: Ns = Ns(1);
pub const PROXY: Ns = Ns(2);

pub const AS3_URI: &str = "http://adobe.com/AS3/2006/builtin";
pub const PROXY_URI: &str = "http://www.adobe.com/2006/actionscript/flash/proxy";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NsKind {
    Public,
    Internal,
    Protected,
    StaticProtected,
    Explicit,
    /// Private namespaces are never equal, so each gets its own number.
    Private(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClassId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Prop {
    Slot(u32, bool),
    Method(u32),
    /// Getter and setter method numbers, `NONE` when missing.
    Access(u32, u32),
}

pub const NONE: u32 = u32::MAX;

/// A property name ready for lookup.
#[derive(Debug, Clone)]
pub struct PropName {
    pub ns: Rc<[Ns]>,
    pub key: Key,
    pub attribute: bool,
    /// `*`, used by XML.
    pub any: bool,
    /// The tables this name was last found in, and where.
    cache: [Cell<(u32, Prop)>; 2],
}

impl PropName {
    pub fn new(ns: Rc<[Ns]>, key: Key) -> Self {
        Self { ns, key, attribute: false, any: false, cache: [const { Cell::new((0, Prop::Slot(0, false))) }; 2] }
    }

    /// Where this name is in a table it was found in before.
    #[inline]
    fn known(&self, table: u32) -> Option<Prop> {
        self.cache.iter().map(Cell::get).find(|(id, _)| *id == table).map(|(_, prop)| prop)
    }

    pub fn public(name: &str) -> Self {
        Self::new(Rc::new([PUBLIC]), Key::from_text(&Str::new(name)))
    }

    /// No namespaces at all stands for any namespace.
    pub fn is_public(&self) -> bool {
        self.ns.is_empty() || self.ns.contains(&PUBLIC)
    }

    pub fn text(&self) -> Str {
        match &self.key {
            Key::Str(s) => s.clone(),
            Key::Index(i) => Str::from(i.to_string()),
            Key::Object(_) => Str::new("[object]"),
        }
    }
}

/// A name from a script's constant pool.
#[derive(Debug)]
pub struct Name {
    pub ns: Option<Rc<[Ns]>>,
    pub name: Option<Str>,
    pub attribute: bool,
    pub any: bool,
    pub generic: Option<(u32, u32)>,
    /// Set when nothing has to come from the stack.
    pub fixed: Option<PropName>,
    kind: Cell<Option<Kind>>,
}

impl Name {
    /// The class with this name is known to exist.
    pub fn is_resolved(&self) -> bool {
        self.kind.get().is_some()
    }

    /// The type this names, if it was looked up before.
    #[inline]
    pub fn known_kind(&self) -> Option<Kind> {
        self.kind.get()
    }
}

/// What a typed variable accepts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Any,
    Void,
    Int,
    Uint,
    Number,
    Bool,
    Str,
    Object,
    Class(ClassId),
}

#[derive(Clone)]
pub enum Code {
    Native(NativeFn),
    Abc(Rc<Unit>, u32),
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub value: Value,
    pub with: bool,
}

pub struct Func {
    pub code: Code,
    pub name: Str,
    pub scope: Rc<Vec<Scope>>,
    /// Class that declares this method, for `super`.
    pub class: Option<ClassId>,
    /// Methods reject extra arguments, plain functions ignore them.
    pub is_method: bool,
}

#[derive(Clone)]
pub struct Slot {
    pub default: Value,
    pub kind: SlotKind,
}

#[derive(Clone)]
pub enum SlotKind {
    Fixed(Kind),
    Named(Rc<Unit>, u32),
}

pub struct VTable {
    pub id: u32,
    pub class: ClassId,
    pub props: HashMap<Str, Vec<(Ns, Prop)>>,
    pub methods: Vec<Rc<Func>>,
    pub slots: Vec<Slot>,
    pub dynamic: bool,
}

impl VTable {
    pub fn find(&self, ns: &[Ns], name: &str) -> Option<Prop> {
        let ns = if ns.is_empty() { &[PUBLIC] } else { ns };
        self.props.get(name)?.iter().find(|(n, _)| ns.contains(n)).map(|(_, p)| *p)
    }
}

pub struct Object {
    pub vt: Rc<VTable>,
    /// The number of `vt`, which is looked at far more often than the rest.
    kind: u32,
    pub slots: Vec<Value>,
    pub table: Option<Box<Table>>,
    pub proto: Option<Obj>,
    pub native: Native,
    pub listeners: Vec<Listener>,
}

/// A function waiting for an event.
#[derive(Clone)]
pub struct Listener {
    pub kind: Str,
    pub function: Value,
    pub capture: bool,
    pub priority: i32,
}

pub type Visit = fn(&dyn Any, u32, &mut dyn FnMut(&Value));

/// What the player must provide for its own objects to be garbage collected.
#[derive(Clone, Copy)]
pub struct HostHooks {
    /// Reports every value that the numbered host object keeps alive.
    pub visit: Visit,
    pub free: fn(&mut dyn Any, u32),
    /// Contents of a ByteArray class whose data is embedded in a file.
    pub embedded: fn(&mut Vm, ClassId) -> Option<Vec<u8>>,
}

impl Object {
    fn new(vt: Rc<VTable>, slots: Vec<Value>, proto: Option<Obj>, native: Native) -> Self {
        Self { kind: vt.id, vt, slots, table: None, proto, native, listeners: Vec::new() }
    }

    #[inline]
    pub fn kind(&self) -> u32 {
        self.kind
    }

    pub fn set_vtable(&mut self, vt: Rc<VTable>) {
        self.kind = vt.id;
        self.vt = vt;
    }

    pub fn table_mut(&mut self) -> &mut Table {
        self.table.get_or_insert_default()
    }
}

/// Data behind built in classes.
#[derive(Default)]
pub enum Native {
    #[default]
    None,
    Array(Vec<Option<Value>>),
    Vector(Box<Vector>),
    Function(Rc<Func>, Option<Value>),
    Class(ClassId),
    Global,
    Namespace(Option<Str>, Str),
    QName(Option<Str>, Str),
    Dictionary,
    Bytes(Box<Bytes>),
    Date(f64),
    RegExp(Box<Regex>),
    /// Data owned by the player outside the script engine.
    Host(u32),
    Xml(xml::Id),
    XmlList(Box<xml::List>),
    /// Player data that refers to no script objects.
    Shared(Rc<dyn Any>),
}

pub struct Vector {
    pub items: Vec<Value>,
    pub fixed: bool,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Bytes {
    pub data: Vec<u8>,
    pub pos: usize,
    pub little_endian: bool,
    /// Objects are written in the older format, AMF 0.
    pub old_objects: bool,
}

pub struct Regex {
    pub source: Str,
    pub flags: String,
    pub program: Option<regress::Regex>,
    pub last_index: usize,
}

pub struct Class {
    pub name: Str,
    pub package: Str,
    pub base: Option<ClassId>,
    pub instance: Rc<VTable>,
    pub object: Obj,
    pub prototype: Obj,
    pub init: Option<Rc<Func>>,
    pub alloc: fn() -> Native,
    /// Used for `Class(value)`.
    pub call: Option<NativeFn>,
    /// Replaces the normal `new Class()`.
    pub construct: Option<NativeFn>,
    pub interfaces: Vec<ClassId>,
    pub is_interface: bool,
    pub is_final: bool,
    pub protected: Option<Ns>,
    /// Type argument of a `Vector.<T>` class.
    pub element: Option<Kind>,
    /// Where a class from a script was defined.
    pub source: Option<(Rc<Unit>, u32)>,
}

/// One loaded ABC file.
pub struct Unit {
    pub abc: Abc,
    pub names: Vec<Name>,
    pub namespaces: Vec<Ns>,
    pub domain: usize,
    /// Code of each method that has run.
    pub code: Vec<OnceCell<Box<crate::lower::Decoded>>>,
    pub activations: RefCell<HashMap<(u32, u32), Rc<VTable>>>,
    /// Global object of each script once it has started.
    pub globals: RefCell<Vec<Option<Obj>>>,
    pub classes: RefCell<Vec<Option<Obj>>>,
}

#[derive(Clone)]
enum Definition {
    Global(Obj),
    Script(Rc<Unit>, usize),
}

#[derive(Default)]
struct Domain {
    parent: Option<usize>,
    names: HashMap<Str, Vec<(Ns, Definition)>>,
}

/// Classes the engine itself refers to.
#[derive(Clone, Copy)]
pub struct Core {
    pub object: ClassId,
    pub class: ClassId,
    pub function: ClassId,
    pub array: ClassId,
    pub string: ClassId,
    pub number: ClassId,
    pub int: ClassId,
    pub uint: ClassId,
    pub boolean: ClassId,
    pub namespace: ClassId,
    pub qname: ClassId,
    pub vector: ClassId,
    pub global: ClassId,
}

pub struct Vm {
    pub objects: Vec<Option<Object>>,
    pub classes: Vec<Class>,
    pub core: Core,
    pub output: Vec<String>,
    pub start: Instant,
    pub depth: usize,
    /// When the running script must give control back.
    pub deadline: Option<Instant>,
    pub domain_memory: Option<Obj>,
    /// Domain of the script code being run.
    pub current_domain: usize,
    pub random: u64,
    /// Where the last error went through, and that error.
    pub trace: Vec<String>,
    pub traced: Option<Obj>,
    pub xml: xml::Arena,
    /// Names given to classes for saving them.
    pub aliases: Vec<(Str, ClassId)>,
    /// Backward jumps taken, to check the clock now and then.
    pub steps: u32,
    ns_ids: HashMap<(NsKind, Str), Ns>,
    pub ns_names: Vec<(NsKind, Str)>,
    next_private: u32,
    /// Goes up whenever a class or another table of properties is made.
    pub next_table: u32,
    /// State of the player that owns this engine.
    pub host: Box<dyn Any>,
    pub hooks: Option<HostHooks>,
    free: Vec<u32>,
    live_after_collect: usize,
    units: Vec<Rc<Unit>>,
    builtin_global: Option<Obj>,
    domains: Vec<Domain>,
    vectors: Vec<(Kind, ClassId)>,
    /// Classes that name an interface which does not exist yet.
    late_interfaces: Vec<(ClassId, PropName)>,
    /// Empty lists that keep their memory, for the locals and stacks of calls.
    pub spare_values: Vec<Vec<Value>>,
    pub spare_scopes: Vec<Vec<Scope>>,
    native_classes: HashMap<String, ClassId>,
    /// `flash.utils.Proxy`, once it exists.
    proxy: Option<ClassId>,
}

impl Vm {
    pub fn new() -> Self {
        let zero = ClassId(0);
        let mut vm = Self {
            objects: Vec::new(),
            classes: Vec::new(),
            core: Core {
                object: zero,
                class: zero,
                function: zero,
                array: zero,
                string: zero,
                number: zero,
                int: zero,
                uint: zero,
                boolean: zero,
                namespace: zero,
                qname: zero,
                vector: zero,
                global: zero,
            },
            output: Vec::new(),
            start: Instant::now(),
            depth: 0,
            deadline: None,
            domain_memory: None,
            current_domain: 0,
            random: 0x9E37_79B9_7F4A_7C15,
            trace: Vec::new(),
            traced: None,
            xml: xml::Arena::default(),
            aliases: Vec::new(),
            steps: 0,
            ns_ids: HashMap::default(),
            ns_names: Vec::new(),
            next_private: 0,
            next_table: 1,
            host: Box::new(()),
            hooks: None,
            free: Vec::new(),
            live_after_collect: 0,
            units: Vec::new(),
            builtin_global: None,
            domains: vec![Domain::default()],
            vectors: Vec::new(),
            late_interfaces: Vec::new(),
            spare_values: Vec::new(),
            spare_scopes: Vec::new(),
            native_classes: HashMap::default(),
            proxy: None,
        };
        vm.namespace(NsKind::Public, &Str::new(""));
        vm.namespace(NsKind::Public, &Str::new(AS3_URI));
        vm.namespace(NsKind::Public, &Str::new(PROXY_URI));
        crate::builtins::register(&mut vm);
        vm
    }

    pub fn namespace(&mut self, kind: NsKind, uri: &Str) -> Ns {
        // Calls through a built in interface, like `flash.events:IEventDispatcher`.
        // Its functions are plain public ones here.
        if kind == NsKind::Public
            && uri.starts_with("flash.")
            && let Some((_, name)) = uri.split_once(":I")
            && name.starts_with(|c: char| c.is_ascii_uppercase())
        {
            return PUBLIC;
        }
        if let Some(ns) = self.ns_ids.get(&(kind, uri.clone())) {
            return *ns;
        }
        let ns = Ns(self.ns_names.len() as u32);
        self.ns_names.push((kind, uri.clone()));
        self.ns_ids.insert((kind, uri.clone()), ns);
        ns
    }

    // ----- Errors -----

    pub fn error(&mut self, class: &str, id: u32, message: &str) -> Throw {
        let class = self.native_class(class);
        let text = if id == 0 { message.to_owned() } else { format!("Error #{id}: {message}") };
        match self.construct(class, &[Value::from(text), Value::Int(id as i32)]) {
            Ok(error) => Throw::Value(error),
            Err(error) => error,
        }
    }

    pub fn type_error(&mut self, id: u32, message: &str) -> Throw {
        self.error("TypeError", id, message)
    }

    pub fn null_error(&mut self, value: &Value) -> Throw {
        if matches!(value, Value::Undefined) {
            self.type_error(1010, "A term is undefined and has no properties.")
        } else {
            self.type_error(
                1009,
                "Cannot access a property or method of a null object reference.",
            )
        }
    }

    /// Text shown to the user for an error that no script caught.
    pub fn describe(&mut self, error: Throw) -> String {
        match error {
            Throw::Fatal(text) => text,
            Throw::Value(value) => {
                // Making the text can run scripts, which could fail too.
                let trace = std::mem::take(&mut self.trace);
                let is_it = value.object() == self.traced;
                let mut text = match self.to_str(&value) {
                    Ok(text) => text.to_string(),
                    Err(_) => "unknown script error".into(),
                };
                for place in trace.iter().filter(|_| is_it) {
                    text.push('\n');
                    text.push_str(place);
                }
                text
            }
        }
    }

    // ----- Objects -----

    #[inline]
    pub fn get(&self, object: Obj) -> &Object {
        self.objects[object.0 as usize].as_ref().expect("live object")
    }

    #[inline]
    pub fn get_mut(&mut self, object: Obj) -> &mut Object {
        self.objects[object.0 as usize].as_mut().expect("live object")
    }

    pub fn class(&self, id: ClassId) -> &Class {
        &self.classes[id.0 as usize]
    }

    pub fn native_class(&self, name: &str) -> ClassId {
        self.native_classes.get(name).copied().unwrap_or(self.core.object)
    }

    pub fn add(&mut self, object: Object) -> Obj {
        if let Some(slot) = self.free.pop() {
            self.objects[slot as usize] = Some(object);
            return Obj(slot);
        }
        self.objects.push(Some(object));
        Obj(self.objects.len() as u32 - 1)
    }

    /// Creates an instance without running its constructor.
    pub fn alloc(&mut self, class: ClassId) -> Obj {
        let info = self.class(class);
        let object = Object::new(
            info.instance.clone(),
            info.instance.slots.iter().map(|s| s.default.clone()).collect(),
            Some(info.prototype),
            (info.alloc)(),
        );
        self.add(object)
    }

    pub fn alloc_with(&mut self, class: ClassId, native: Native) -> Obj {
        let object = self.alloc(class);
        self.get_mut(object).native = native;
        object
    }

    pub fn new_object(&mut self) -> Obj {
        self.alloc(self.core.object)
    }

    pub fn new_array(&mut self, items: Vec<Value>) -> Value {
        let items = items.into_iter().map(Some).collect();
        Value::Object(self.alloc_with(self.core.array, Native::Array(items)))
    }

    pub fn new_function(&mut self, func: Rc<Func>, this: Option<Value>) -> Value {
        Value::Object(self.alloc_with(self.core.function, Native::Function(func, this)))
    }

    pub fn native_function(&mut self, name: &str, code: NativeFn) -> Value {
        let func = Func {
            code: Code::Native(code),
            name: Str::new(name),
            scope: Rc::default(),
            class: None,
            is_method: false,
        };
        self.new_function(Rc::new(func), None)
    }

    pub fn class_of(&self, value: &Value) -> Option<ClassId> {
        Some(match value {
            Value::Undefined | Value::Null => return None,
            Value::Bool(_) => self.core.boolean,
            Value::Int(_) => self.core.int,
            Value::Uint(_) => self.core.uint,
            Value::Number(n) => {
                if n.fract() == 0.0 && *n == (*n as i32) as f64 {
                    self.core.int
                } else {
                    self.core.number
                }
            }
            Value::Str(_) => self.core.string,
            Value::Object(o) => self.get(*o).vt.class,
        })
    }

    pub fn vtable(&self, value: &Value) -> Option<Rc<VTable>> {
        match value {
            Value::Object(o) => Some(self.get(*o).vt.clone()),
            _ => self.class_of(value).map(|c| self.class(c).instance.clone()),
        }
    }

    /// `flash.display::Sprite`
    pub fn qualified_name(&self, class: ClassId) -> String {
        let class = self.class(class);
        if class.package.is_empty() {
            class.name.to_string()
        } else {
            format!("{}::{}", class.package, class.name)
        }
    }

    /// Name used in error messages.
    pub fn describe_type(&self, value: &Value) -> String {
        if let Value::Object(o) = value
            && let Native::Class(id) = self.get(*o).native
        {
            return format!("{}$", self.qualified_name(id).replace("::", "."));
        }
        match value {
            Value::Undefined => "undefined".into(),
            Value::Null => "null".into(),
            _ => self
                .class_of(value)
                .map_or(String::new(), |c| self.qualified_name(c).replace("::", ".")),
        }
    }

    pub fn is_subclass(&self, class: ClassId, target: ClassId) -> bool {
        let mut current = Some(class);
        while let Some(id) = current {
            let info = self.class(id);
            if id == target || info.interfaces.contains(&target) {
                return true;
            }
            // Every vector of objects counts as a `Vector.<*>`.
            if let (Some(own), Some(Kind::Any)) = (info.element, self.class(target).element)
                && !matches!(own, Kind::Int | Kind::Uint | Kind::Number)
            {
                return true;
            }
            current = info.base;
        }
        false
    }

    pub fn is_type(&self, value: &Value, target: ClassId) -> bool {
        let core = &self.core;
        if target == core.object {
            return !value.is_nothing();
        }
        let number = match value {
            Value::Int(i) => *i as f64,
            Value::Uint(u) => *u as f64,
            Value::Number(n) => *n,
            _ => return self.class_of(value).is_some_and(|c| self.is_subclass(c, target)),
        };
        target == core.number
            || (target == core.int && number == (number as i32) as f64)
            || (target == core.uint && number == (number as u32) as f64)
    }

    pub fn is_native(&self, value: &Value, class: &str) -> bool {
        self.is_type(value, self.native_class(class))
    }

    // ----- Property access -----

    fn find(&self, vt: &VTable, name: &PropName) -> Option<Prop> {
        if let Some(prop) = name.known(vt.id) {
            return Some(prop);
        }
        let Key::Str(text) = &name.key else { return None };
        if name.attribute {
            return None;
        }
        let prop = vt.find(&name.ns, text)?;
        name.cache[1].set(name.cache[0].replace((vt.id, prop)));
        Some(prop)
    }

    pub fn has_trait(&self, value: &Value, name: &PropName) -> bool {
        match value {
            Value::Object(o) => self.find(&self.get(*o).vt, name).is_some(),
            _ => self.vtable(value).is_some_and(|vt| self.find(&vt, name).is_some()),
        }
    }

    /// The variable with a name that was looked up on this kind of object before.
    #[inline]
    pub fn known_slot(&self, target: &Value, name: &PropName) -> Option<&Value> {
        let object = self.get(target.object()?);
        match name.known(object.kind)? {
            Prop::Slot(slot, _) => object.slots.get(slot as usize),
            _ => None,
        }
    }

    /// Sets a variable that was looked up before, if the value needs no more
    /// than a simple check. Hands the value back otherwise.
    #[inline]
    fn set_known(
        &mut self,
        target: &Value,
        name: &PropName,
        mut value: Value,
        init: bool,
    ) -> Result<(), Value> {
        let Value::Object(o) = target else { return Err(value) };
        let object = self.get(*o);
        let Some(Prop::Slot(slot, constant)) = name.known(object.kind) else { return Err(value) };
        if constant && !init {
            return Err(value);
        }
        let kind = match object.vt.slots.get(slot as usize).map(|s| &s.kind) {
            Some(SlotKind::Fixed(kind)) => Some(*kind),
            Some(SlotKind::Named(_, 0)) => Some(Kind::Any),
            Some(SlotKind::Named(unit, name)) => {
                unit.names.get(*name as usize).and_then(|n| n.kind.get())
            }
            None => None,
        };
        if let (Some(Kind::Number), Value::Int(n)) = (kind, &value) {
            value = Value::Number(*n as f64);
        }
        if !kind.is_some_and(|kind| self.fits(&value, kind)) {
            return Err(value);
        }
        self.get_mut(*o).slots[slot as usize] = value;
        Ok(())
    }

    /// Whether a variable can take a value as it is. No does not mean that
    /// it cannot take it at all.
    #[inline]
    pub fn fits(&self, value: &Value, kind: Kind) -> bool {
        match (kind, value) {
            (Kind::Any, _)
            | (Kind::Number, Value::Number(_))
            | (Kind::Int, Value::Int(_))
            | (Kind::Uint, Value::Uint(_))
            | (Kind::Bool, Value::Bool(_))
            | (Kind::Str, Value::Str(_) | Value::Null)
            | (Kind::Class(_), Value::Null) => true,
            (Kind::Class(id), Value::Object(o)) => self.get(*o).vt.class == id,
            _ => false,
        }
    }

    pub fn get_property(&mut self, target: &Value, name: &PropName) -> Res<Value> {
        if let Some(value) = self.known_slot(target, name) {
            return Ok(value.clone());
        }
        let Some(vt) = self.vtable(target) else { return Err(self.null_error(target)) };
        if xml::is_xml(self, target)
            && let Some(value) = xml::get(self, target, name)
        {
            return Ok(value);
        }
        match self.find(&vt, name) {
            Some(prop) => self.get_trait(target, &vt, prop, name),
            None => self.get_dynamic(target, &vt, name),
        }
    }

    pub fn get_trait(
        &mut self,
        target: &Value,
        vt: &VTable,
        prop: Prop,
        name: &PropName,
    ) -> Res<Value> {
        match prop {
            Prop::Slot(slot, _) => Ok(target
                .object()
                .and_then(|o| self.get(o).slots.get(slot as usize).cloned())
                .unwrap_or_default()),
            Prop::Method(m) => {
                Ok(self.new_function(vt.methods[m as usize].clone(), Some(target.clone())))
            }
            Prop::Access(NONE, _) => {
                let message = format!(
                    "Illegal read of write-only property {} on {}.",
                    name.text(),
                    self.describe_type(target)
                );
                Err(self.error("ReferenceError", 1077, &message))
            }
            Prop::Access(getter, _) => self.call(&vt.methods[getter as usize], target, &[]),
        }
    }

    fn get_dynamic(&mut self, target: &Value, vt: &VTable, name: &PropName) -> Res<Value> {
        if let Value::Object(o) = target {
            let object = self.get(*o);
            match (&object.native, &name.key) {
                (Native::Array(items), Key::Index(i)) => {
                    if let Some(Some(value)) = items.get(*i as usize) {
                        return Ok(value.clone());
                    }
                }
                (Native::Vector(vector), Key::Index(i)) => {
                    let length = vector.items.len();
                    return match vector.items.get(*i as usize) {
                        Some(value) => Ok(value.clone()),
                        None => Err(self.range_error(*i as f64, length)),
                    };
                }
                (Native::Vector(vector), Key::Str(s)) => {
                    let length = vector.items.len();
                    let number = crate::value::parse_number(s);
                    if !number.is_nan() && !s.is_empty() {
                        return Err(self.range_error(number, length));
                    }
                }
                (Native::Bytes(bytes), Key::Index(i)) => {
                    let byte = bytes.data.get(*i as usize);
                    return Ok(byte.map_or(Value::Undefined, |b| Value::Uint(*b as u32)));
                }
                (Native::Function(..), Key::Str(s)) if &**s == "prototype" => {
                    return Ok(self.function_prototype(*o));
                }
                _ => {}
            }
            if self.is_proxy(target) {
                let argument = self.proxy_name(name);
                return self.call_proxy(target, "getProperty", &[argument]);
            }
        }
        if name.is_public()
            && let Some(value) = self.find_dynamic(target, &name.key)
        {
            return Ok(value);
        }
        if vt.dynamic && name.is_public() {
            return Ok(Value::Undefined);
        }
        let message = format!(
            "Property {} not found on {} and there is no default value.",
            self.name_text(name),
            self.describe_type(target)
        );
        Err(self.error("ReferenceError", 1069, &message))
    }

    /// Name as it appears in error messages, with its namespace if private.
    fn name_text(&self, name: &PropName) -> String {
        match name.ns.first() {
            Some(ns) if name.ns.len() == 1 && !self.ns_names[ns.0 as usize].1.is_empty() => {
                format!("{}::{}", self.ns_names[ns.0 as usize].1, name.text())
            }
            _ => name.text().to_string(),
        }
    }

    pub fn range_error(&mut self, index: f64, length: usize) -> Throw {
        let index = crate::value::number_to_string(index);
        self.error("RangeError", 1125, &format!("The index {index} is out of range {length}."))
    }

    /// Searches the object's own dynamic properties, then its prototypes.
    pub fn find_dynamic(&self, target: &Value, key: &Key) -> Option<Value> {
        let mut current = match target {
            Value::Object(o) => Some(*o),
            _ => self.class_of(target).map(|c| self.class(c).prototype),
        };
        while let Some(o) = current {
            let object = self.get(o);
            if let Some(value) = object.table.as_ref().and_then(|t| t.get(key)) {
                return Some(value.clone());
            }
            if let (Native::Array(items), Key::Index(i)) = (&object.native, key)
                && let Some(Some(value)) = items.get(*i as usize)
            {
                return Some(value.clone());
            }
            current = object.proto;
        }
        None
    }

    fn function_prototype(&mut self, function: Obj) -> Value {
        let key = Key::from_text(&Str::new("prototype"));
        if let Some(value) = self.get(function).table.as_ref().and_then(|t| t.get(&key)) {
            return value.clone();
        }
        if matches!(&self.get(function).native, Native::Function(_, Some(_))) {
            return Value::Null;
        }
        let prototype = self.new_object();
        let constructor = Key::from_text(&Str::new("constructor"));
        self.get_mut(prototype).table_mut().set_hidden(constructor, Value::Object(function));
        self.get_mut(function).table_mut().set_hidden(key, Value::Object(prototype));
        Value::Object(prototype)
    }

    pub fn is_proxy(&self, target: &Value) -> bool {
        match self.proxy {
            Some(proxy) => self.class_of(target).is_some_and(|c| self.is_subclass(c, proxy)),
            None => false,
        }
    }

    fn proxy_name(&mut self, name: &PropName) -> Value {
        Value::Str(name.text())
    }

    fn call_proxy(&mut self, target: &Value, method: &str, args: &[Value]) -> Res<Value> {
        let name = PropName::new(Rc::new([PROXY]), Key::Str(Str::new(method)));
        self.call_property(target, &name, args)
    }

    pub fn set_property(&mut self, target: &Value, name: &PropName, value: Value) -> Res<()> {
        self.store(target, name, value, false)
    }

    /// Like `set_property`, but may also set constants.
    pub fn init_property(&mut self, target: &Value, name: &PropName, value: Value) -> Res<()> {
        self.store(target, name, value, true)
    }

    #[inline]
    fn store(&mut self, target: &Value, name: &PropName, value: Value, init: bool) -> Res<()> {
        let value = match self.set_known(target, name, value, init) {
            Ok(()) => return Ok(()),
            Err(value) => value,
        };
        let Some(vt) = self.vtable(target) else { return Err(self.null_error(target)) };
        if xml::is_xml(self, target) {
            return xml::set(self, target, name, &value);
        }
        match self.find(&vt, name) {
            Some(prop) => self.set_trait(target, &vt, prop, name, value, init),
            None => self.set_dynamic(target, &vt, name, value),
        }
    }

    pub fn set_trait(
        &mut self,
        target: &Value,
        vt: &VTable,
        prop: Prop,
        name: &PropName,
        value: Value,
        init: bool,
    ) -> Res<()> {
        let (id, message) = match prop {
            Prop::Slot(slot, constant) if init || !constant => {
                return self.set_slot(target, slot, value);
            }
            Prop::Access(_, setter) if setter != NONE => {
                self.call(&vt.methods[setter as usize], target, &[value])?;
                return Ok(());
            }
            Prop::Method(_) => (1037, "Cannot assign to a method"),
            _ => (1074, "Illegal write to read-only property"),
        };
        let message = format!("{message} {} on {}.", name.text(), self.describe_type(target));
        Err(self.error("ReferenceError", id, &message))
    }

    pub fn set_slot(&mut self, target: &Value, slot: u32, value: Value) -> Res<()> {
        let Value::Object(o) = target else { return Ok(()) };
        let vt = self.get(*o).vt.clone();
        let Some(info) = vt.slots.get(slot as usize) else {
            return Err(Throw::Fatal("a script used a variable that does not exist".into()));
        };
        let value = match &info.kind {
            SlotKind::Fixed(kind) => self.coerce_kind(value, *kind)?,
            SlotKind::Named(unit, name) => self.coerce(value, unit, *name)?,
        };
        self.get_mut(*o).slots[slot as usize] = value;
        Ok(())
    }

    fn set_dynamic(
        &mut self,
        target: &Value,
        vt: &VTable,
        name: &PropName,
        value: Value,
    ) -> Res<()> {
        if let Value::Object(o) = target {
            if let (Native::Vector(vector), Key::Index(i)) = (&self.get(*o).native, &name.key) {
                let (length, fixed, kind) = (vector.items.len(), vector.fixed, vector.kind);
                let index = *i as usize;
                if index > length || (index == length && fixed) {
                    return Err(self.range_error(index as f64, length));
                }
                let value = self.coerce_kind(value, kind)?;
                if let Native::Vector(vector) = &mut self.get_mut(*o).native {
                    if index == length {
                        vector.items.push(value);
                    } else {
                        vector.items[index] = value;
                    }
                }
                return Ok(());
            }
            if let (Native::Bytes(_), Key::Index(i)) = (&self.get(*o).native, &name.key) {
                let byte = self.to_i32(&value)? as u8;
                let index = *i as usize;
                if index >= MAX_BYTES {
                    return Err(self.error("RangeError", 2006, "The supplied index is out of bounds."));
                }
                if let Native::Bytes(bytes) = &mut self.get_mut(*o).native {
                    if index >= bytes.data.len() {
                        bytes.data.resize(index + 1, 0);
                    }
                    bytes.data[index] = byte;
                }
                return Ok(());
            }
            if self.is_proxy(target) {
                let argument = self.proxy_name(name);
                self.call_proxy(target, "setProperty", &[argument, value])?;
                return Ok(());
            }
            if vt.dynamic && name.is_public() {
                let object = self.get_mut(*o);
                if let (Native::Array(items), Key::Index(i)) = (&mut object.native, &name.key) {
                    let index = *i as usize;
                    // Far away entries are kept apart so that `a[4e9] = 1`
                    // does not reserve gigabytes.
                    if index < items.len() {
                        items[index] = Some(value);
                        return Ok(());
                    }
                    if index <= items.len() + MAX_ARRAY_GAP {
                        items.resize(index, None);
                        items.push(Some(value));
                        return Ok(());
                    }
                }
                object.table_mut().set(name.key.clone(), value);
                return Ok(());
            }
        }
        let message = format!(
            "Cannot create property {} on {}.",
            self.name_text(name),
            self.describe_type(target)
        );
        Err(self.error("ReferenceError", 1056, &message))
    }

    pub fn delete_property(&mut self, target: &Value, name: &PropName) -> Res<bool> {
        let Some(vt) = self.vtable(target) else { return Err(self.null_error(target)) };
        if xml::is_xml(self, target) {
            return xml::delete(self, target, name);
        }
        if self.find(&vt, name).is_some() {
            return Ok(false);
        }
        if self.is_proxy(target) {
            let argument = self.proxy_name(name);
            return Ok(self.call_proxy(target, "deleteProperty", &[argument])?.to_bool());
        }
        let Value::Object(o) = target else { return Ok(false) };
        if !vt.dynamic || !name.is_public() {
            return Ok(false);
        }
        let object = self.get_mut(*o);
        if let (Native::Array(items), Key::Index(i)) = (&mut object.native, &name.key)
            && let Some(item) = items.get_mut(*i as usize)
        {
            *item = None;
            return Ok(true);
        }
        if let Some(table) = &mut object.table {
            table.remove(&name.key);
        }
        Ok(true)
    }

    /// True if the object itself has the property, ignoring prototypes.
    pub fn has_own(&self, target: &Value, name: &PropName) -> bool {
        if xml::is_xml(self, target) {
            return xml::has(self, target, name);
        }
        if self.has_trait(target, name) {
            return true;
        }
        let Value::Object(o) = target else { return false };
        let object = self.get(*o);
        match (&object.native, &name.key) {
            (Native::Array(items), Key::Index(i)) if (*i as usize) < items.len() => {
                items[*i as usize].is_some()
            }
            (Native::Vector(vector), Key::Index(i)) => (*i as usize) < vector.items.len(),
            (Native::Bytes(bytes), Key::Index(i)) => (*i as usize) < bytes.data.len(),
            _ => name.is_public() && object.table.as_ref().is_some_and(|t| t.has(&name.key)),
        }
    }

    pub fn has_property(&mut self, target: &Value, name: &PropName) -> Res<bool> {
        if self.is_proxy(target) && !self.has_trait(target, name) {
            let argument = self.proxy_name(name);
            return Ok(self.call_proxy(target, "hasProperty", &[argument])?.to_bool());
        }
        Ok(self.has_own(target, name)
            || (name.is_public() && self.find_dynamic(target, &name.key).is_some()))
    }

    pub fn call_property(&mut self, target: &Value, name: &PropName, args: &[Value]) -> Res<Value> {
        if let Value::Object(o) = target {
            let object = self.get(*o);
            if let Some(Prop::Method(m)) = name.known(object.kind) {
                let method = object.vt.methods[m as usize].clone();
                return self.call(&method, target, args);
            }
        }
        let Some(vt) = self.vtable(target) else { return Err(self.null_error(target)) };
        let prop = self.find(&vt, name);
        if let Some(Prop::Method(m)) = prop {
            return self.call(&vt.methods[m as usize], target, args);
        }
        if prop.is_none() && self.is_proxy(target) {
            let mut all = vec![self.proxy_name(name)];
            all.extend_from_slice(args);
            return self.call_proxy(target, "callProperty", &all);
        }
        if prop.is_none() && xml::is_xml(self, target) {
            return match self.find_dynamic(target, &name.key).filter(|f| self.is_callable(f)) {
                Some(function) => self.call_value(&function, target, args),
                None => xml::call_on_text(self, target, name, args),
            };
        }
        let function = match prop {
            Some(prop) => self.get_trait(target, &vt, prop, name)?,
            None => self.get_dynamic(target, &vt, name)?,
        };
        if !self.is_callable(&function) {
            return Err(self.type_error(1006, &format!("{} is not a function.", name.text())));
        }
        self.call_value(&function, target, args)
    }

    pub fn is_callable(&self, value: &Value) -> bool {
        value.object().is_some_and(|o| {
            matches!(self.get(o).native, Native::Function(..) | Native::Class(_))
        })
    }

    pub fn call_value(&mut self, callee: &Value, this: &Value, args: &[Value]) -> Res<Value> {
        if let Value::Object(o) = callee {
            match &self.get(*o).native {
                Native::Function(func, bound) => {
                    let (func, bound) = (func.clone(), bound.clone());
                    return match bound {
                        Some(bound) => self.call(&func, &bound, args),
                        None => self.call(&func, this, args),
                    };
                }
                Native::Class(id) => return self.call_class(*id, args),
                _ => {}
            }
        }
        Err(self.type_error(1006, "value is not a function."))
    }

    fn call_class(&mut self, id: ClassId, args: &[Value]) -> Res<Value> {
        if let Some(kind) = self.class(id).element {
            return crate::builtins::array::vector_from(self, kind, args);
        }
        if let Some(call) = self.class(id).call {
            let class = Value::Object(self.class(id).object);
            return call(self, &class, args);
        }
        let Some(value) = args.first() else {
            return Err(self.error(
                "ArgumentError",
                1112,
                "Argument count mismatch on class coercion.  Expected 1, got 0.",
            ));
        };
        self.coerce_kind(value.clone(), Kind::Class(id))
    }

    #[inline]
    pub fn call(&mut self, func: &Rc<Func>, this: &Value, args: &[Value]) -> Res<Value> {
        if self.depth >= MAX_DEPTH {
            return Err(self.stack_overflow());
        }
        self.depth += 1;
        let _span = if meter::is_on() { self.measure(func) } else { None };
        let result = match &func.code {
            Code::Native(code) => code(self, this, args),
            Code::Abc(unit, method) => {
                let caller = std::mem::replace(&mut self.current_domain, unit.domain);
                let result = self.run(unit, *method, func, this, args);
                self.current_domain = caller;
                result
            }
        };
        self.depth -= 1;
        result
    }

    /// Times a call, for finding out why a game is slow.
    #[cold]
    fn measure(&self, func: &Func) -> Option<meter::Span> {
        let key = match &func.code {
            Code::Native(code) => (*code as usize, 0),
            Code::Abc(unit, method) => (Rc::as_ptr(unit) as usize, *method),
        };
        meter::function(key, || {
            let class = func.class.map(|c| format!("{}/", self.qualified_name(c)));
            let kind = if matches!(func.code, Code::Native(_)) { "built in " } else { "" };
            format!("{kind}{}{}", class.unwrap_or_default(), &*func.name)
        })
    }

    fn stack_overflow(&mut self) -> Throw {
        // Building the error object needs a little room of its own.
        self.depth -= 8;
        let error = self.error("StackOverflowError", 1023, "Stack overflow occurred.");
        self.depth += 8;
        error
    }

    pub fn construct_value(&mut self, callee: &Value, args: &[Value]) -> Res<Value> {
        if let Value::Object(o) = callee {
            match &self.get(*o).native {
                Native::Class(id) => return self.construct(*id, args),
                Native::Function(func, None) => {
                    let func = func.clone();
                    let prototype = self.function_prototype(*o).object();
                    let object = self.new_object();
                    if prototype.is_some() {
                        self.get_mut(object).proto = prototype;
                    }
                    let this = Value::Object(object);
                    let result = self.call(&func, &this, args)?;
                    return Ok(if result.object().is_some() { result } else { this });
                }
                Native::Function(..) => {
                    return Err(self.type_error(1064, "Cannot call method as constructor."));
                }
                _ => {}
            }
        }
        if callee.is_nothing() {
            return Err(self.null_error(callee));
        }
        Err(self.type_error(1007, "Instantiation attempted on a non-constructor."))
    }

    pub fn construct(&mut self, class: ClassId, args: &[Value]) -> Res<Value> {
        if let Some(construct) = self.class(class).construct {
            let class = Value::Object(self.class(class).object);
            return construct(self, &class, args);
        }
        if self.class(class).is_interface {
            let message = format!("{} is not a constructor.", self.qualified_name(class));
            return Err(self.error("VerifyError", 1001, &message));
        }
        let this = Value::Object(self.alloc(class));
        self.construct_on(class, &this, args)?;
        Ok(this)
    }

    /// Runs the constructor of `class` on an existing object.
    pub fn construct_on(&mut self, class: ClassId, this: &Value, args: &[Value]) -> Res<()> {
        let mut current = Some(class);
        while let Some(id) = current {
            if let Some(init) = self.class(id).init.clone() {
                self.call(&init, this, args)?;
                break;
            }
            current = self.class(id).base;
        }
        Ok(())
    }

    // ----- Definitions -----

    pub fn new_domain(&mut self, parent: usize) -> usize {
        self.domains.push(Domain { parent: Some(parent), names: HashMap::default() });
        self.domains.len() - 1
    }

    pub fn parent_domain(&self, domain: usize) -> Option<usize> {
        self.domains[domain].parent
    }

    pub fn domain_count(&self) -> usize {
        self.domains.len()
    }

    fn definition(&self, domain: usize, name: &PropName) -> Option<Definition> {
        let Key::Str(text) = &name.key else { return None };
        // Parents come first: a loaded file cannot replace existing classes.
        if let Some(parent) = self.domains[domain].parent
            && let Some(found) = self.definition(parent, name)
        {
            return Some(found);
        }
        let found = self.domains[domain].names.get(text)?;
        let wanted = |ns: &Ns| name.ns.contains(ns) || (name.ns.is_empty() && *ns == PUBLIC);
        found.iter().find(|(ns, _)| wanted(ns)).map(|(_, d)| d.clone())
    }

    /// Finds the global object that defines a name, starting its script if needed.
    pub fn find_global(&mut self, domain: usize, name: &PropName) -> Res<Option<Obj>> {
        match self.definition(domain, name) {
            None => Ok(None),
            Some(Definition::Global(o)) => Ok(Some(o)),
            Some(Definition::Script(unit, index)) => Ok(Some(self.start_script(&unit, index)?)),
        }
    }

    pub fn find_definition(&mut self, domain: usize, name: &PropName) -> Res<Option<Value>> {
        match self.find_global(domain, name)? {
            Some(global) => Ok(Some(self.get_property(&Value::Object(global), name)?)),
            None => Ok(None),
        }
    }

    /// Looks up `package.Name` or `package::Name`.
    pub fn find_class(&mut self, domain: usize, qualified: &str) -> Res<Option<Value>> {
        let (package, name) = qualified
            .rsplit_once("::")
            .or_else(|| qualified.rsplit_once('.'))
            .unwrap_or(("", qualified));
        let ns = self.namespace(NsKind::Public, &Str::new(package));
        self.find_definition(domain, &PropName::new(Rc::new([ns]), Key::Str(Str::new(name))))
    }

    pub fn class_id(&self, value: &Value) -> Option<ClassId> {
        match self.get(value.object()?).native {
            Native::Class(id) => Some(id),
            _ => None,
        }
    }

    pub fn load_abc(&mut self, data: &[u8], domain: usize) -> Res<Rc<Unit>> {
        let abc = abc::parse(data).map_err(|e| Throw::Fatal(e.0))?;
        self.next_private += 1;
        let base = self.next_private;
        self.next_private += abc.namespaces.len() as u32;
        let mut namespaces = Vec::new();
        for (index, (kind, uri)) in abc.namespaces.iter().enumerate() {
            let uri = pool(&abc.strings, *uri)?.clone();
            let kind = match kind {
                0x17 => NsKind::Internal,
                0x18 => NsKind::Protected,
                0x19 => NsKind::Explicit,
                0x1A => NsKind::StaticProtected,
                0x05 => NsKind::Private(base + index as u32),
                _ => NsKind::Public,
            };
            namespaces.push(self.namespace(kind, &uri));
        }
        let mut names = Vec::new();
        for multiname in &abc.multinames {
            let ns: Option<Rc<[Ns]>> = match multiname.namespaces {
                Namespaces::One(0) => Some(Rc::new([])),
                Namespaces::One(index) => Some(Rc::new([*pool(&namespaces, index)?])),
                Namespaces::Set(index) => {
                    let set = pool(&abc.namespace_sets, index)?;
                    let set: Res<Vec<Ns>> =
                        set.iter().map(|i| pool(&namespaces, *i).copied()).collect();
                    Some(set?.into())
                }
                Namespaces::FromStack => None,
            };
            let any = multiname.name == Some(0) && multiname.generic.is_none();
            let name = match multiname.name {
                Some(index) => Some(pool(&abc.strings, index)?.clone()),
                None => None,
            };
            let fixed = match (&ns, &name) {
                (Some(ns), Some(name)) => {
                    let mut fixed = PropName::new(ns.clone(), Key::from_text(name));
                    fixed.attribute = multiname.attribute;
                    fixed.any = any;
                    Some(fixed)
                }
                _ => None,
            };
            names.push(Name {
                ns,
                name,
                attribute: multiname.attribute,
                any,
                generic: multiname.generic,
                fixed,
                kind: Cell::new(None),
            });
        }
        let mut unit = Unit {
            globals: RefCell::new(vec![None; abc.scripts.len()]),
            classes: RefCell::new(vec![None; abc.classes.len()]),
            abc,
            names,
            namespaces,
            domain,
            code: vec![],
            activations: RefCell::default(),
        };
        unit.code.resize_with(unit.abc.methods.len(), OnceCell::new);
        let unit = Rc::new(unit);
        self.units.push(unit.clone());
        for (index, script) in unit.abc.scripts.iter().enumerate() {
            for item in &script.traits {
                let (ns, name) = trait_name(&unit, item)?;
                let list = self.domains[domain].names.entry(name).or_default();
                if !list.iter().any(|(n, _)| *n == ns) {
                    list.push((ns, Definition::Script(unit.clone(), index)));
                }
            }
        }
        Ok(unit)
    }

    /// Runs the entry point of a loaded file, which is its last script.
    pub fn run_unit(&mut self, unit: &Rc<Unit>) -> Res<()> {
        if let Some(last) = unit.abc.scripts.len().checked_sub(1) {
            self.start_script(unit, last)?;
        }
        Ok(())
    }

    fn start_script(&mut self, unit: &Rc<Unit>, index: usize) -> Res<Obj> {
        if let Some(global) = unit.globals.borrow()[index] {
            return Ok(global);
        }
        let script = &unit.abc.scripts[index];
        let base = self.class(self.core.object).instance.clone();
        let scope = Rc::new(Vec::new());
        // Methods of the global object need the object in their scope, so make
        // the object first and swap in its real table afterwards.
        let global = self.add(Object::new(
            base.clone(),
            Vec::new(),
            Some(self.class(self.core.object).prototype),
            Native::Global,
        ));
        let value = Value::Object(global);
        let mut scopes = Vec::clone(&scope);
        scopes.push(Scope { value: value.clone(), with: false });
        let scopes = Rc::new(scopes);
        let core = self.core.global;
        let vt = self.build_vtable(&base, unit, &script.traits, core, None, scopes.clone(), true)?;
        let object = self.get_mut(global);
        object.slots = vt.slots.iter().map(|s| s.default.clone()).collect();
        object.set_vtable(Rc::new(vt));
        unit.globals.borrow_mut()[index] = Some(global);
        let func = Func {
            code: Code::Abc(unit.clone(), script.method),
            name: Str::new("global$init"),
            scope: Rc::default(),
            class: None,
            is_method: true,
        };
        self.call(&Rc::new(func), &value, &[])?;
        Ok(global)
    }

    fn table_id(&mut self) -> u32 {
        self.next_table += 1;
        self.next_table
    }

    /// Extends a table with the members declared in `traits`.
    #[allow(clippy::too_many_arguments)]
    fn build_vtable(
        &mut self,
        base: &VTable,
        unit: &Rc<Unit>,
        traits: &[Trait],
        class: ClassId,
        owner: Option<ClassId>,
        scope: Rc<Vec<Scope>>,
        dynamic: bool,
    ) -> Res<VTable> {
        let mut vt = VTable {
            id: self.table_id(),
            class,
            props: base.props.clone(),
            methods: base.methods.clone(),
            slots: base.slots.clone(),
            dynamic,
        };
        let first_slot = vt.slots.len();
        for item in traits {
            let (ns, name) = trait_name(unit, item)?;
            let func = |method: u32| {
                Rc::new(Func {
                    code: Code::Abc(unit.clone(), method),
                    name: name.clone(),
                    scope: scope.clone(),
                    class: owner,
                    is_method: true,
                })
            };
            let list = vt.props.entry(name.clone()).or_default();
            let existing = list.iter().find(|(n, _)| *n == ns).map(|(_, p)| *p);
            let slot = |slots: &mut Vec<Slot>, id: u32, slot: Slot| {
                // Numbered slots only make sense when nothing was inherited.
                let at = if id > 0 && first_slot == 0 { id as usize - 1 } else { slots.len() };
                if at > 0xFFFF {
                    return Err(Throw::Fatal("a script has too many variables".into()));
                }
                while slots.len() <= at {
                    slots.push(Slot { default: Value::Undefined, kind: SlotKind::Fixed(Kind::Any) });
                }
                slots[at] = slot;
                Ok(at as u32)
            };
            let prop = match &item.kind {
                TraitKind::Slot { id, type_name, value, constant } => {
                    let default = match value {
                        Some((kind, index)) => self.constant(unit, *kind, *index)?,
                        None => default_for(unit, *type_name),
                    };
                    let info = Slot { default, kind: SlotKind::Named(unit.clone(), *type_name) };
                    Prop::Slot(slot(&mut vt.slots, *id, info)?, *constant)
                }
                TraitKind::Class { id, .. } | TraitKind::Function { id, .. } => {
                    let info = Slot { default: Value::Undefined, kind: SlotKind::Fixed(Kind::Any) };
                    Prop::Slot(slot(&mut vt.slots, *id, info)?, true)
                }
                TraitKind::Method { method } => match existing {
                    Some(Prop::Method(at)) => {
                        vt.methods[at as usize] = func(*method);
                        Prop::Method(at)
                    }
                    _ => {
                        vt.methods.push(func(*method));
                        Prop::Method(vt.methods.len() as u32 - 1)
                    }
                },
                TraitKind::Getter { method } | TraitKind::Setter { method } => {
                    let (mut get, mut set) = match existing {
                        Some(Prop::Access(get, set)) => (get, set),
                        _ => (NONE, NONE),
                    };
                    let is_getter = matches!(item.kind, TraitKind::Getter { .. });
                    let which = if is_getter { &mut get } else { &mut set };
                    if *which == NONE {
                        *which = vt.methods.len() as u32;
                        vt.methods.push(func(*method));
                    } else {
                        vt.methods[*which as usize] = func(*method);
                    }
                    Prop::Access(get, set)
                }
            };
            let list = vt.props.entry(name).or_default();
            // An accessor pair can be visible under several namespaces.
            for (_, other) in list.iter_mut() {
                if Some(*other) == existing {
                    *other = prop;
                }
            }
            if existing.is_none() {
                list.push((ns, prop));
            }
        }
        Ok(vt)
    }

    pub fn constant(&mut self, unit: &Unit, kind: u8, index: u32) -> Res<Value> {
        Ok(match kind {
            0x03 => Value::Int(*pool(&unit.abc.ints, index)?),
            0x04 => Value::Uint(*pool(&unit.abc.uints, index)?),
            0x06 => Value::Number(*pool(&unit.abc.doubles, index)?),
            0x01 => Value::Str(pool(&unit.abc.strings, index)?.clone()),
            0x0A => Value::Bool(false),
            0x0B => Value::Bool(true),
            0x0C => Value::Null,
            0x05 | 0x08 | 0x16..=0x1A => {
                let ns = *pool(&unit.namespaces, index)?;
                self.new_namespace(ns)
            }
            _ => Value::Undefined,
        })
    }

    pub fn new_namespace(&mut self, ns: Ns) -> Value {
        let uri = self.ns_names[ns.0 as usize].1.clone();
        let object = self.alloc_with(self.core.namespace, Native::Namespace(None, uri));
        // Remember exactly which namespace this is, since private ones share a uri.
        self.get_mut(object).slots = vec![Value::Uint(ns.0)];
        Value::Object(object)
    }

    /// Turns a Namespace object, or text, back into a namespace.
    pub fn namespace_of(&mut self, value: &Value) -> Res<Ns> {
        if let Value::Object(o) = value
            && let Native::Namespace(_, uri) = &self.get(*o).native
        {
            if let Some(Value::Uint(ns)) = self.get(*o).slots.first() {
                return Ok(Ns(*ns));
            }
            let uri = uri.clone();
            return Ok(self.namespace(NsKind::Public, &uri));
        }
        let uri = self.to_str(value)?;
        Ok(self.namespace(NsKind::Public, &uri))
    }

    pub fn new_activation(&mut self, unit: &Rc<Unit>, method: u32, traits: &[Trait], tag: u32) -> Res<Value> {
        let cached = unit.activations.borrow().get(&(method, tag)).cloned();
        let vt = match cached {
            Some(vt) => vt,
            None => {
                let empty = VTable {
                    id: 0,
                    class: self.core.object,
                    props: HashMap::default(),
                    methods: Vec::new(),
                    slots: Vec::new(),
                    dynamic: false,
                };
                let object = self.core.object;
                let vt =
                    self.build_vtable(&empty, unit, traits, object, None, Rc::default(), false)?;
                let vt = Rc::new(vt);
                unit.activations.borrow_mut().insert((method, tag), vt.clone());
                vt
            }
        };
        let slots = vt.slots.iter().map(|s| s.default.clone()).collect();
        let object = Object::new(
            vt,
            slots,
            None,
            Native::None,
        );
        Ok(Value::Object(self.add(object)))
    }

    pub fn new_class(
        &mut self,
        unit: &Rc<Unit>,
        index: u32,
        base: &Value,
        scope: &[Scope],
    ) -> Res<Value> {
        let (Some(info), Some(statics)) =
            (unit.abc.instances.get(index as usize), unit.abc.classes.get(index as usize))
        else {
            return Err(Throw::Fatal("a script refers to a class that does not exist".into()));
        };
        let base = self.class_id(base);
        if let Some(base) = base
            && self.class(base).is_final
        {
            return Err(self.error("VerifyError", 1103, "Class cannot extend final base class."));
        }
        let mut name = Str::new("");
        let mut package = Str::new("");
        if let Some(fixed) = unit.names.get(info.name as usize).and_then(|n| n.fixed.as_ref()) {
            name = fixed.text();
            if let Some(ns) = fixed.ns.first() {
                let (kind, uri) = &self.ns_names[ns.0 as usize];
                package = match kind {
                    NsKind::Private(_) if uri.is_empty() => Str::new("private"),
                    _ => uri.clone(),
                };
            }
        }
        let mut interfaces = Vec::new();
        for interface in &info.interfaces {
            let Some(fixed) = pool(&unit.names, *interface)?.fixed.clone() else { continue };
            if let Some(value) = self.find_definition(unit.domain, &fixed)?
                && let Some(id) = self.class_id(&value)
            {
                interfaces.push(id);
                interfaces.extend_from_slice(&self.class(id).interfaces.clone());
            } else {
                self.late_interfaces.push((ClassId(self.classes.len() as u32), fixed));
            }
        }
        let id = ClassId(self.classes.len() as u32);
        let object = self.alloc_with(self.core.class, Native::Class(id));
        let mut scopes = scope.to_vec();
        scopes.push(Scope { value: Value::Object(object), with: false });
        let scopes = Rc::new(scopes);

        let prototype = self.new_object();
        self.get_mut(prototype).proto = base.map(|b| self.class(b).prototype);
        let constructor = Key::Str(Str::new("constructor"));
        self.get_mut(prototype).table_mut().set_hidden(constructor, Value::Object(object));

        let init = Func {
            code: Code::Abc(unit.clone(), info.init),
            name: name.clone(),
            scope: scopes.clone(),
            class: Some(id),
            is_method: true,
        };
        let parent = base.map(|b| self.class(b));
        let parent_table = parent.map(|p| p.instance.clone());
        let protected = info.protected.and_then(|p| unit.namespaces.get(p as usize)).copied();
        let class = Class {
            name,
            package,
            base,
            instance: self.class(self.core.object).instance.clone(),
            object,
            prototype,
            init: (!info.is_interface()).then(|| Rc::new(init)),
            alloc: parent.map_or(|| Native::None, |p| p.alloc),
            call: None,
            construct: None,
            interfaces,
            is_interface: info.is_interface(),
            is_final: info.is_final(),
            protected,
            element: None,
            source: Some((unit.clone(), index)),
        };
        let inherited_protected = parent.and_then(|p| p.protected);
        self.classes.push(class);
        if info.is_interface()
            && let Some(name) = pool(&unit.names, info.name)?.fixed.clone()
        {
            self.connect_interface(id, &name);
        }

        let mut parent_table = match parent_table {
            Some(table) => VTable {
                id: 0,
                class: id,
                props: table.props.clone(),
                methods: table.methods.clone(),
                slots: table.slots.clone(),
                dynamic: false,
            },
            None => VTable {
                id: 0,
                class: id,
                props: HashMap::default(),
                methods: Vec::new(),
                slots: Vec::new(),
                dynamic: false,
            },
        };
        // Each class has its own protected namespace. Make what was inherited
        // visible there too, so overrides find what they replace.
        if let (Some(old), Some(new)) = (inherited_protected, protected) {
            for list in parent_table.props.values_mut() {
                if let Some((_, prop)) = list.iter().find(|(ns, _)| *ns == old).copied() {
                    list.push((new, prop));
                }
            }
        }
        let dynamic = !info.is_sealed();
        let instance = self.build_vtable(
            &parent_table,
            unit,
            &info.traits,
            id,
            Some(id),
            scopes.clone(),
            dynamic,
        )?;
        self.classes[id.0 as usize].instance = Rc::new(instance);

        let class_table = self.class(self.core.class).instance.clone();
        let class_class = self.core.class;
        let table = self.build_vtable(
            &class_table,
            unit,
            &statics.traits,
            class_class,
            None,
            scopes.clone(),
            true,
        )?;
        let target = self.get_mut(object);
        target.slots = table.slots.iter().map(|s| s.default.clone()).collect();
        target.set_vtable(Rc::new(table));

        unit.classes.borrow_mut()[index as usize] = Some(object);
        let init = Func {
            code: Code::Abc(unit.clone(), statics.method),
            name: Str::new("cinit"),
            scope: scopes,
            class: None,
            is_method: true,
        };
        self.call(&Rc::new(init), &Value::Object(object), &[])?;
        Ok(Value::Object(object))
    }

    /// Classes can be created before the interfaces they name. Once one of
    /// those exists, add it to every class that was waiting for it.
    fn connect_interface(&mut self, id: ClassId, name: &PropName) {
        let mut added = vec![id];
        added.extend_from_slice(&self.class(id).interfaces.clone());
        let is_it = |wanted: &PropName| {
            wanted.key == name.key && wanted.ns.iter().any(|ns| name.ns.contains(ns))
        };
        let (found, rest) = std::mem::take(&mut self.late_interfaces)
            .into_iter()
            .partition::<Vec<_>, _>(|(_, wanted)| is_it(wanted));
        self.late_interfaces = rest;
        for (waiting, _) in found {
            for (index, class) in self.classes.iter_mut().enumerate() {
                if index == waiting.0 as usize || class.interfaces.contains(&waiting) {
                    class.interfaces.extend_from_slice(&added);
                }
            }
        }
    }

    /// `Vector.<T>` for a given element type.
    pub fn vector_class(&mut self, kind: Kind) -> ClassId {
        if let Some((_, class)) = self.vectors.iter().find(|(k, _)| *k == kind) {
            return *class;
        }
        let element = match kind {
            Kind::Any | Kind::Void => "*".into(),
            Kind::Int => "int".into(),
            Kind::Uint => "uint".into(),
            Kind::Number => "Number".into(),
            Kind::Bool => "Boolean".into(),
            Kind::Str => "String".into(),
            Kind::Object => "Object".into(),
            Kind::Class(id) => self.qualified_name(id),
        };
        let id = ClassId(self.classes.len() as u32);
        let object = self.alloc_with(self.core.class, Native::Class(id));
        let base = self.class(self.core.vector);
        let (table, prototype) = (base.instance.clone(), base.prototype);
        let (init, alloc, construct) = (base.init.clone(), base.alloc, base.construct);
        let instance = VTable {
            id: self.table_id(),
            class: id,
            props: table.props.clone(),
            methods: table.methods.clone(),
            slots: table.slots.clone(),
            dynamic: false,
        };
        self.classes.push(Class {
            name: Str::from(format!("Vector.<{element}>")),
            package: Str::new("__AS3__.vec"),
            base: Some(self.core.vector),
            instance: Rc::new(instance),
            object,
            prototype,
            init,
            alloc,
            call: None,
            construct,
            interfaces: Vec::new(),
            is_interface: false,
            is_final: true,
            protected: None,
            element: Some(kind),
            source: None,
        });
        self.vectors.push((kind, id));
        id
    }

    pub fn new_vector(&mut self, kind: Kind, items: Vec<Value>) -> Value {
        let class = self.vector_class(kind);
        let vector = Vector { items, fixed: false, kind };
        Value::Object(self.alloc_with(class, Native::Vector(Box::new(vector))))
    }

    // ----- Types -----

    pub fn kind_of_class(&self, class: ClassId) -> Kind {
        let core = &self.core;
        match class {
            c if c == core.int => Kind::Int,
            c if c == core.uint => Kind::Uint,
            c if c == core.number => Kind::Number,
            c if c == core.boolean => Kind::Bool,
            c if c == core.string => Kind::Str,
            c if c == core.object => Kind::Object,
            c => Kind::Class(c),
        }
    }

    pub fn resolve_kind(&mut self, unit: &Rc<Unit>, index: u32) -> Res<Kind> {
        if index == 0 {
            return Ok(Kind::Any);
        }
        let name = pool(&unit.names, index)?;
        if let Some(kind) = name.kind.get() {
            return Ok(kind);
        }
        let kind = if let Some((_, argument)) = name.generic {
            let argument = self.resolve_kind(unit, argument)?;
            Kind::Class(self.vector_class(argument))
        } else {
            let Some(fixed) = &name.fixed else { return Ok(Kind::Any) };
            if &*fixed.text() == "void" && fixed.is_public() {
                Kind::Void
            } else {
                // Do not start a script just to check a type. If its class does
                // not exist yet, no value can have that type either.
                let class = match self.definition(unit.domain, fixed) {
                    None => return Ok(Kind::Object),
                    Some(Definition::Global(o)) => self.get_property(&Value::Object(o), fixed)?,
                    Some(Definition::Script(unit, script)) => {
                        let global = unit.globals.borrow()[script];
                        match global {
                            Some(g) => self.get_property(&Value::Object(g), fixed)?,
                            None => return Ok(Kind::Object),
                        }
                    }
                };
                match self.class_id(&class) {
                    Some(id) => self.kind_of_class(id),
                    None => return Ok(Kind::Object),
                }
            }
        };
        name.kind.set(Some(kind));
        Ok(kind)
    }

    #[inline]
    pub fn coerce(&mut self, value: Value, unit: &Rc<Unit>, type_name: u32) -> Res<Value> {
        let known = unit.names.get(type_name as usize).and_then(|n| n.kind.get());
        if known.is_some_and(|kind| self.fits(&value, kind)) {
            return Ok(value);
        }
        let kind = self.resolve_kind(unit, type_name)?;
        self.coerce_kind(value, kind)
    }

    pub fn coerce_kind(&mut self, value: Value, kind: Kind) -> Res<Value> {
        Ok(match (kind, &value) {
            (Kind::Any, _) => value,
            (Kind::Void, _) => Value::Undefined,
            (Kind::Int, Value::Int(_)) => value,
            (Kind::Int, _) => Value::Int(self.to_i32(&value)?),
            (Kind::Uint, Value::Uint(_)) => value,
            (Kind::Uint, _) => Value::Uint(self.to_i32(&value)? as u32),
            (Kind::Number, Value::Number(_)) => value,
            (Kind::Number, _) => Value::Number(self.to_number(&value)?),
            (Kind::Bool, _) => Value::Bool(value.to_bool()),
            (Kind::Str, Value::Str(_)) => value,
            (_, Value::Undefined | Value::Null) => Value::Null,
            (Kind::Str, _) => Value::Str(self.to_str(&value)?),
            (Kind::Object, _) => value,
            (Kind::Class(id), Value::Object(o)) if self.get(*o).vt.class == id => value,
            (Kind::Class(id), _) => {
                if self.is_type(&value, id) {
                    return Ok(value);
                }
                let from = match &value {
                    Value::Object(o) => {
                        format!("{}@{:08x}", self.describe_type(&value).replace('.', "::"), o.0)
                    }
                    Value::Str(s) => format!("\"{}\"", &**s),
                    _ => self.to_str(&value)?.to_string(),
                };
                let to = self.qualified_name(id).replace("::", ".");
                let message = format!("Type Coercion failed: cannot convert {from} to {to}.");
                return Err(self.type_error(1034, &message));
            }
        })
    }
}

// ----- Garbage collection -----

struct Marker<'a> {
    vm: &'a Vm,
    marked: Vec<bool>,
    xml: Vec<bool>,
    tables: HashSet<u32>,
    pending: Vec<Obj>,
}

impl Marker<'_> {
    fn object(&mut self, object: Obj) {
        if !std::mem::replace(&mut self.marked[object.0 as usize], true) {
            self.pending.push(object);
        }
    }

    fn value(&mut self, value: &Value) {
        if let Value::Object(object) = value {
            self.object(*object);
        }
    }

    fn func(&mut self, func: &Func) {
        func.scope.iter().for_each(|s| self.value(&s.value));
    }

    fn table(&mut self, table: &VTable) {
        if self.tables.insert(table.id) {
            table.methods.iter().for_each(|m| self.func(m));
            table.slots.iter().for_each(|s| self.value(&s.default));
        }
    }

    fn run(&mut self) {
        let vm = self.vm;
        while let Some(object) = self.pending.pop() {
            let object = vm.get(object);
            self.table(&object.vt);
            object.slots.iter().for_each(|v| self.value(v));
            object.listeners.iter().for_each(|l| self.value(&l.function));
            if let Some(proto) = object.proto {
                self.object(proto);
            }
            for entry in object.table.iter().flat_map(|t| t.iter()) {
                self.value(&entry.value);
                if let Key::Object(key) = entry.key {
                    self.object(key);
                }
            }
            match &object.native {
                Native::Array(items) => items.iter().flatten().for_each(|v| self.value(v)),
                Native::Vector(vector) => vector.items.iter().for_each(|v| self.value(v)),
                Native::Function(func, this) => {
                    self.func(func);
                    this.iter().for_each(|v| self.value(v));
                }
                Native::Host(id) => {
                    if let Some(hooks) = vm.hooks {
                        (hooks.visit)(&*vm.host, *id, &mut |v| self.value(v));
                    }
                }
                Native::Xml(id) => vm.xml.mark(*id, &mut self.xml),
                Native::XmlList(list) => {
                    let target = list.target.as_ref().map(|t| &t.0);
                    list.items.iter().chain(target).for_each(|i| vm.xml.mark(*i, &mut self.xml));
                }
                _ => {}
            }
        }
    }
}

impl Vm {
    /// Frees objects nothing refers to. Must only be called while no script is
    /// running, because values held by running scripts are not looked at.
    /// Returns false if there was too little to clean up.
    pub fn collect(&mut self, roots: &[Value]) -> bool {
        let live = self.objects.len() - self.free.len() + self.xml.live();
        if self.depth > 0 || live < self.live_after_collect * 2 + 50_000 {
            return false;
        }
        let mut marker = Marker {
            vm: self,
            marked: vec![false; self.objects.len()],
            xml: vec![false; self.xml.slots()],
            tables: HashSet::new(),
            pending: Vec::new(),
        };
        roots.iter().for_each(|v| marker.value(v));
        for object in [self.builtin_global, self.domain_memory].into_iter().flatten() {
            marker.object(object);
        }
        for class in &self.classes {
            marker.object(class.object);
            marker.object(class.prototype);
            marker.table(&class.instance);
            class.init.iter().for_each(|f| marker.func(f));
        }
        for unit in &self.units {
            for object in unit.globals.borrow().iter().chain(unit.classes.borrow().iter()).flatten() {
                marker.object(*object);
            }
            unit.activations.borrow().values().for_each(|t| marker.table(t));
        }
        marker.run();
        let (marked, marked_xml) = (marker.marked, marker.xml);
        self.xml.sweep(&marked_xml);
        let mut freed_hosts = Vec::new();
        for (index, object) in self.objects.iter_mut().enumerate() {
            if marked[index] {
                continue;
            }
            if let Some(object) = object.take() {
                if let Native::Host(id) = object.native {
                    freed_hosts.push(id);
                }
                self.free.push(index as u32);
            }
        }
        if let Some(hooks) = self.hooks {
            freed_hosts.into_iter().for_each(|id| (hooks.free)(&mut *self.host, id));
        }
        self.live_after_collect = self.objects.len() - self.free.len() + self.xml.live();
        true
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}

/// Deepest allowed nesting of script calls.
const MAX_DEPTH: usize = 1000;
const MAX_ARRAY_GAP: usize = 1 << 20;
pub const MAX_BYTES: usize = 1 << 29;

pub fn pool<T>(items: &[T], index: u32) -> Res<&T> {
    items
        .get(index as usize)
        .ok_or_else(|| Throw::Fatal("a script refers to something that does not exist".into()))
}

fn trait_name(unit: &Unit, item: &Trait) -> Res<(Ns, Str)> {
    let name = pool(&unit.names, item.name)?;
    let ns = name.ns.as_ref().and_then(|ns| ns.first()).copied().unwrap_or(PUBLIC);
    Ok((ns, name.name.clone().unwrap_or_else(|| Str::new(""))))
}

/// Starting value of a variable that declares a type but no value.
fn default_for(unit: &Unit, type_name: u32) -> Value {
    if type_name == 0 {
        return Value::Undefined;
    }
    let name = unit.names.get(type_name as usize).and_then(|n| n.fixed.as_ref());
    let Some(name) = name.filter(|n| n.is_public()) else { return Value::Null };
    match &*name.text() {
        "int" => Value::Int(0),
        "uint" => Value::Uint(0),
        "Number" => Value::Number(f64::NAN),
        "Boolean" => Value::Bool(false),
        _ => Value::Null,
    }
}

/// Describes a class implemented in Rust.
pub struct Builder<'a> {
    vm: &'a mut Vm,
    package: Str,
    name: Str,
    base: Option<ClassId>,
    ns: Ns,
    table: VTable,
    statics: VTable,
    values: Vec<Value>,
    prototype: Vec<(&'static str, NativeFn)>,
    alloc: Option<fn() -> Native>,
    init: Option<NativeFn>,
    call: Option<NativeFn>,
    construct: Option<NativeFn>,
    is_final: bool,
    is_interface: bool,
    interfaces: Vec<ClassId>,
}

impl Vm {
    /// Starts describing a native class. `base` is empty only for Object.
    pub fn define(&mut self, package: &str, name: &str, base: &str) -> Builder<'_> {
        let base = self.native_classes.get(base).copied();
        let copy = |vm: &mut Vm, from: Option<Rc<VTable>>| VTable {
            id: vm.table_id(),
            class: ClassId(0),
            props: from.as_ref().map(|t| t.props.clone()).unwrap_or_default(),
            methods: from.as_ref().map(|t| t.methods.clone()).unwrap_or_default(),
            slots: from.as_ref().map(|t| t.slots.clone()).unwrap_or_default(),
            dynamic: false,
        };
        let parent = base.map(|b| self.class(b).instance.clone());
        let table = copy(self, parent);
        let class_table = self.native_classes.get("Class").copied();
        let class_table = class_table.map(|c| self.class(c).instance.clone());
        let mut statics = copy(self, class_table);
        statics.dynamic = true;
        let values = statics.slots.iter().map(|s| s.default.clone()).collect();
        // Members of the core language live in the AS3 namespace, and as
        // functions on the prototype. Everything else is simply public.
        let ns = if package.is_empty() || package == "__AS3__.vec" { AS3 } else { PUBLIC };
        Builder {
            vm: self,
            package: Str::new(package),
            name: Str::new(name),
            base,
            ns,
            table,
            statics,
            values,
            prototype: Vec::new(),
            alloc: None,
            init: None,
            call: None,
            construct: None,
            is_final: false,
            is_interface: false,
            interfaces: Vec::new(),
        }
    }

    /// Makes all native classes and functions visible to scripts.
    pub fn publish(
        &mut self,
        functions: &[(&str, &str, NativeFn)],
        constants: &[(&str, &str, Value)],
    ) {
        let mut entries: Vec<(Str, Str, Value)> = Vec::new();
        for class in self.native_classes.values() {
            let class = self.class(*class);
            entries.push((class.package.clone(), class.name.clone(), Value::Object(class.object)));
        }
        for (package, name, code) in functions {
            let function = self.native_function(name, *code);
            entries.push((Str::new(package), Str::new(name), function));
        }
        for (package, name, value) in constants {
            entries.push((Str::new(package), Str::new(name), value.clone()));
        }
        let mut vt = VTable {
            id: self.table_id(),
            class: self.core.global,
            props: HashMap::default(),
            methods: Vec::new(),
            slots: Vec::new(),
            dynamic: true,
        };
        let mut slots = Vec::new();
        let global = Obj(self.objects.len() as u32);
        for (package, name, value) in entries {
            let ns = self.namespace(NsKind::Public, &package);
            let prop = Prop::Slot(vt.slots.len() as u32, true);
            vt.slots.push(Slot { default: Value::Undefined, kind: SlotKind::Fixed(Kind::Any) });
            slots.push(value);
            vt.props.entry(name.clone()).or_default().push((ns, prop));
            let list = self.domains[0].names.entry(name).or_default();
            list.push((ns, Definition::Global(global)));
        }
        let proto = Some(self.class(self.core.object).prototype);
        let added = self.add(Object::new(
            Rc::new(vt),
            slots,
            proto,
            Native::Global,
        ));
        debug_assert_eq!(added, global);
        self.builtin_global = Some(added);
    }
}

impl Builder<'_> {
    fn func(&self, name: &str, code: NativeFn) -> Rc<Func> {
        Rc::new(Func {
            code: Code::Native(code),
            name: Str::new(name),
            scope: Rc::default(),
            class: None,
            is_method: true,
        })
    }

    fn insert(table: &mut VTable, ns: Ns, name: &str, prop: Prop) {
        let list = table.props.entry(Str::new(name)).or_default();
        list.retain(|(n, _)| *n != ns);
        list.push((ns, prop));
    }

    pub fn alloc(mut self, alloc: fn() -> Native) -> Self {
        self.alloc = Some(alloc);
        self
    }
    pub fn init(mut self, init: NativeFn) -> Self {
        self.init = Some(init);
        self
    }
    pub fn call(mut self, call: NativeFn) -> Self {
        self.call = Some(call);
        self
    }
    pub fn construct(mut self, construct: NativeFn) -> Self {
        self.construct = Some(construct);
        self
    }
    pub fn dynamic(mut self) -> Self {
        self.table.dynamic = true;
        self
    }
    pub fn is_final(mut self) -> Self {
        self.is_final = true;
        self
    }
    pub fn implements(mut self, names: &[&str]) -> Self {
        self.interfaces.extend(names.iter().map(|n| self.vm.native_class(n)));
        self
    }
    pub fn interface(mut self) -> Self {
        self.is_interface = true;
        self
    }

    pub fn method_in(mut self, ns: Ns, name: &'static str, code: NativeFn) -> Self {
        let func = self.func(name, code);
        let at = match self.table.find(&[ns], name) {
            Some(Prop::Method(at)) => {
                self.table.methods[at as usize] = func;
                at
            }
            _ => {
                self.table.methods.push(func);
                self.table.methods.len() as u32 - 1
            }
        };
        Self::insert(&mut self.table, ns, name, Prop::Method(at));
        self
    }

    pub fn method(mut self, name: &'static str, code: NativeFn) -> Self {
        let ns = self.ns;
        if ns == AS3 {
            self.prototype.push((name, code));
        }
        self.method_in(ns, name, code)
    }

    /// A method found only through the prototype, so objects can replace it.
    pub fn proto(mut self, name: &'static str, code: NativeFn) -> Self {
        self.prototype.push((name, code));
        self
    }

    pub fn getter(mut self, name: &'static str, code: NativeFn) -> Self {
        let func = self.func(name, code);
        self.table.methods.push(func);
        let getter = self.table.methods.len() as u32 - 1;
        let setter = match self.table.find(&[PUBLIC], name) {
            Some(Prop::Access(_, set)) => set,
            _ => NONE,
        };
        Self::insert(&mut self.table, PUBLIC, name, Prop::Access(getter, setter));
        self
    }

    pub fn setter(mut self, name: &'static str, code: NativeFn) -> Self {
        let func = self.func(name, code);
        self.table.methods.push(func);
        let setter = self.table.methods.len() as u32 - 1;
        let getter = match self.table.find(&[PUBLIC], name) {
            Some(Prop::Access(get, _)) => get,
            _ => NONE,
        };
        Self::insert(&mut self.table, PUBLIC, name, Prop::Access(getter, setter));
        self
    }

    pub fn accessor(self, name: &'static str, get: NativeFn, set: NativeFn) -> Self {
        self.getter(name, get).setter(name, set)
    }

    pub fn slot(mut self, name: &'static str, default: Value, kind: Kind) -> Self {
        let at = self.table.slots.len() as u32;
        self.table.slots.push(Slot { default, kind: SlotKind::Fixed(kind) });
        Self::insert(&mut self.table, PUBLIC, name, Prop::Slot(at, false));
        self
    }

    pub fn static_method(mut self, name: &'static str, code: NativeFn) -> Self {
        let func = self.func(name, code);
        self.statics.methods.push(func);
        let prop = Prop::Method(self.statics.methods.len() as u32 - 1);
        Self::insert(&mut self.statics, PUBLIC, name, prop);
        if self.ns == AS3 {
            Self::insert(&mut self.statics, AS3, name, prop);
        }
        self
    }

    pub fn static_accessor(mut self, name: &'static str, get: NativeFn, set: Option<NativeFn>) -> Self {
        let func = self.func(name, get);
        self.statics.methods.push(func);
        let getter = self.statics.methods.len() as u32 - 1;
        let mut setter = NONE;
        if let Some(set) = set {
            let func = self.func(name, set);
            self.statics.methods.push(func);
            setter = self.statics.methods.len() as u32 - 1;
        }
        Self::insert(&mut self.statics, PUBLIC, name, Prop::Access(getter, setter));
        self
    }

    pub fn constant(mut self, name: &str, value: impl Into<Value>) -> Self {
        let at = self.values.len() as u32;
        self.statics.slots.push(Slot { default: Value::Undefined, kind: SlotKind::Fixed(Kind::Any) });
        self.values.push(value.into());
        Self::insert(&mut self.statics, PUBLIC, name, Prop::Slot(at, true));
        self
    }

    pub fn constants(self, pairs: &[(&str, &str)]) -> Self {
        pairs.iter().fold(self, |b, (name, value)| b.constant(name, Value::str(value)))
    }

    pub fn build(self) -> ClassId {
        let Builder { vm, mut table, mut statics, base, name, .. } = self;
        let id = ClassId(vm.classes.len() as u32);
        table.class = id;
        // Object and Class are made before the Class class exists. `register`
        // corrects those two afterwards.
        statics.class = vm.native_classes.get("Class").copied().unwrap_or(ClassId(0));
        let instance = Rc::new(table);
        let object_table = match vm.native_classes.get("Object") {
            Some(object) => vm.class(*object).instance.clone(),
            None => instance.clone(),
        };
        let prototype = vm.add(Object::new(
            object_table,
            Vec::new(),
            base.map(|b| vm.class(b).prototype),
            Native::None,
        ));
        let class_proto = vm.native_classes.get("Class").map(|c| vm.class(*c).prototype);
        let object = vm.add(Object::new(
            Rc::new(statics),
            self.values,
            class_proto,
            Native::Class(id),
        ));
        let constructor = Key::Str(Str::new("constructor"));
        vm.get_mut(prototype).table_mut().set_hidden(constructor, Value::Object(object));
        let init = self.init.map(|code| {
            Rc::new(Func {
                code: Code::Native(code),
                name: name.clone(),
                scope: Rc::default(),
                class: Some(id),
                is_method: true,
            })
        });
        let inherited = base.map(|b| vm.class(b).alloc);
        vm.classes.push(Class {
            name: name.clone(),
            package: self.package,
            base,
            instance,
            object,
            prototype,
            init,
            alloc: self.alloc.or(inherited).unwrap_or(|| Native::None),
            call: self.call,
            construct: self.construct,
            interfaces: self.interfaces,
            is_interface: self.is_interface,
            is_final: self.is_final,
            protected: None,
            element: None,
            source: None,
        });
        vm.native_classes.insert(name.to_string(), id);
        if &*name == "Proxy" {
            vm.proxy = Some(id);
        }
        if vm.native_classes.contains_key("Function") {
            for (name, code) in self.prototype {
                let function = vm.native_function(name, code);
                let key = Key::Str(Str::new(name));
                vm.get_mut(prototype).table_mut().set_hidden(key, function);
            }
        }
        id
    }
}
