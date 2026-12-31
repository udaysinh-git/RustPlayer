//! Turns trees into bytecode.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::Fault;
use crate::abc::{self, Abc, Constant, Exception, Trait, TraitKind};
use crate::code::{Code, Label};
use crate::tree::*;

const AS3: &str = "http://adobe.com/AS3/2006/builtin";
const VECTOR: &str = "__AS3__.vec";

/// Namespaces that come with the player: where they are and what they stand for.
const BUILT_IN_SPACES: [(&str, &str, &str); 2] = [
    ("flash.utils", "flash_proxy", "http://www.adobe.com/2006/actionscript/flash/proxy"),
    ("flash.utils", "object_proxy", "http://www.adobe.com/2006/actionscript/flash/objectproxy"),
];

/// Classes the player has in no package.
const TOP_CLASSES: [&str; 30] = [
    "ArgumentError", "Array", "Boolean", "Class", "Date", "DefinitionError", "Error", "EvalError", "Function",
    "JSON", "Math", "Namespace", "Number", "Object", "QName", "RangeError", "ReferenceError", "RegExp",
    "SecurityError", "String", "SyntaxError", "TypeError", "URIError", "Vector", "VerifyError", "XML",
    "XMLList", "int", "uint", "void",
];

/// What the player's own classes extend. Classes that extend these can use the
/// constants of all of them.
const BUILT_IN_BASES: [(&str, &str); 16] = [
    ("flash.display.MovieClip", "flash.display.Sprite"),
    ("flash.display.Sprite", "flash.display.DisplayObjectContainer"),
    ("flash.display.Loader", "flash.display.DisplayObjectContainer"),
    ("flash.display.DisplayObjectContainer", "flash.display.InteractiveObject"),
    ("flash.display.SimpleButton", "flash.display.InteractiveObject"),
    ("flash.text.TextField", "flash.display.InteractiveObject"),
    ("flash.display.InteractiveObject", "flash.display.DisplayObject"),
    ("flash.display.Shape", "flash.display.DisplayObject"),
    ("flash.display.Bitmap", "flash.display.DisplayObject"),
    ("flash.display.DisplayObject", "flash.events.EventDispatcher"),
    ("flash.media.Sound", "flash.events.EventDispatcher"),
    ("flash.utils.Timer", "flash.events.EventDispatcher"),
    ("flash.net.URLLoader", "flash.events.EventDispatcher"),
    ("flash.events.MouseEvent", "flash.events.Event"),
    ("flash.events.KeyboardEvent", "flash.events.Event"),
    ("flash.events.TimerEvent", "flash.events.Event"),
];

type Name = (String, String);

fn split(path: &str) -> Name {
    match path.rsplit_once('.') {
        Some((package, name)) => (package.into(), name.into()),
        None => (String::new(), path.into()),
    }
}

fn join(name: &Name) -> String {
    if name.0.is_empty() { name.1.clone() } else { format!("{}.{}", name.0, name.1) }
}

struct Known {
    namespace: u32,
    /// Its base class, once all files have been looked at.
    base: Option<Name>,
}

struct Program {
    abc: Abc,
    classes: HashMap<Name, Known>,
    /// Namespaces declared in the source.
    spaces: HashMap<Name, u32>,
    faults: Vec<(usize, Fault)>,
}

/// What names mean in one file or class.
struct Scope {
    file: usize,
    file_name: u32,
    /// Byte where each line starts.
    lines: Rc<Vec<usize>>,
    /// Classes that can be used by their short name.
    short: HashMap<String, Name>,
    packages: HashSet<String>,
    has_wildcards: bool,
    namespaces: Vec<u32>,
    /// All of `namespaces` as one constant.
    set: u32,
    /// For what comes after `super.`: these and those of the base classes.
    super_set: u32,
    /// Namespaces with a name.
    spaces: HashMap<String, u32>,
    /// Package of the class, and its package and name together.
    owner: Option<(String, String)>,
    /// Constants of the class, which only its constructors can set.
    constants: HashSet<String>,
}

pub fn program(files: &[(&str, &str, &File)]) -> Result<Vec<u8>, Vec<(usize, Fault)>> {
    let mut program = Program { abc: Abc::default(), classes: HashMap::new(), spaces: HashMap::new(), faults: Vec::new() };
    for (index, (_, _, file)) in files.iter().enumerate() {
        for class in &file.classes {
            let (kind, package) = home(file, class, index);
            let namespace = program.abc.namespace(kind, &package);
            let name = (if class.in_package { file.package.clone() } else { package }, class.name.clone());
            if program.classes.insert(name, Known { namespace, base: None }).is_some() {
                let message = format!("there is more than one class called {}", class.name);
                program.faults.push((index, Fault { at: class.at, message }));
            }
        }
    }
    for (index, (_, _, file)) in files.iter().enumerate() {
        program.declare_spaces(index, file);
    }
    let scopes: Vec<Scope> =
        files.iter().enumerate().map(|(index, (name, text, file))| program.scope(index, name, text, file)).collect();
    for (index, (_, _, file)) in files.iter().enumerate() {
        for class in &file.classes {
            let base = program.find_class(&scopes[index], class.base.as_deref().unwrap_or("Object"));
            if let Some(known) = program.classes.get_mut(&own_name(file, class, index)) {
                known.base = Some(base);
            }
        }
    }
    // The last script is the one that runs first.
    for (index, (_, _, file)) in files.iter().enumerate().rev() {
        program.script(&scopes[index], file);
    }
    if program.faults.is_empty() { Ok(program.abc.write()) } else { Err(program.faults) }
}

/// Kind and name of the namespace a class is in.
fn home(file: &File, class: &Class, index: usize) -> (u8, String) {
    match (class.in_package, class.attributes.access) {
        (true, Access::Public) => (abc::PUBLIC, file.package.clone()),
        (true, _) => (abc::INTERNAL, file.package.clone()),
        (false, _) => (abc::PRIVATE, format!("file {index}")),
    }
}

fn own_name(file: &File, class: &Class, index: usize) -> Name {
    (if class.in_package { file.package.clone() } else { format!("file {index}") }, class.name.clone())
}

impl Program {
    fn declare_spaces(&mut self, index: usize, file: &File) {
        for space in &file.spaces {
            let home = if space.in_package { file.package.clone() } else { format!("file {index}") };
            let namespace = match &space.item.address {
                Address::Own => self.abc.namespace(abc::NAMESPACE, &format!("{home}:{}", space.item.name)),
                Address::Text(address) => self.abc.namespace(abc::NAMESPACE, address),
                Address::Like(path) => {
                    let (package, name) = split(path);
                    let homes = [package, home.clone(), file.package.clone()];
                    match homes.into_iter().find_map(|h| self.spaces.get(&(h, name.clone()))) {
                        Some(known) => *known,
                        None => {
                            let message = format!("there is no namespace called {path}");
                            self.faults.push((index, Fault { at: space.item.at, message }));
                            continue;
                        }
                    }
                }
            };
            self.spaces.insert((home, space.item.name.clone()), namespace);
        }
    }

    /// The namespaces that a file can use by a short name.
    fn named_spaces(&mut self, index: usize, file: &File) -> HashMap<String, u32> {
        let abc = &mut self.abc;
        let mut out = HashMap::from([
            ("AS3".to_string(), abc.namespace(abc::NAMESPACE, AS3)),
            ("public".to_string(), abc.namespace(abc::PUBLIC, "")),
        ]);
        for path in &file.imports {
            let (package, name) = split(path);
            for (home, space, address) in BUILT_IN_SPACES {
                if home == package && (name == "*" || name == space) {
                    out.insert(space.into(), abc.namespace(abc::NAMESPACE, address));
                }
            }
            for (known, namespace) in &self.spaces {
                if known.0 == package && (name == "*" || name == known.1) {
                    out.insert(known.1.clone(), *namespace);
                }
            }
        }
        for home in [String::new(), file.package.clone(), format!("file {index}")] {
            for (known, namespace) in self.spaces.iter().filter(|(known, _)| known.0 == home) {
                out.insert(known.1.clone(), *namespace);
            }
        }
        out
    }

    fn scope(&mut self, index: usize, name: &str, text: &str, file: &File) -> Scope {
        let mut short = HashMap::new();
        let mut packages = HashSet::from([file.package.clone()]);
        let mut wildcards = Vec::new();
        for path in &file.imports {
            let (package, name) = split(path);
            packages.insert(package.clone());
            if name == "*" {
                wildcards.push(package);
            } else {
                short.insert(name.clone(), (package, name));
            }
        }
        for known in self.classes.keys() {
            packages.insert(known.0.clone());
            if wildcards.contains(&known.0) {
                short.entry(known.1.clone()).or_insert_with(|| known.clone());
            }
        }
        for (class, base) in BUILT_IN_BASES {
            for known in [split(class), split(base)] {
                if wildcards.contains(&known.0) {
                    short.entry(known.1.clone()).or_insert(known);
                }
            }
        }
        // Classes nearby win from imported ones.
        for home in [String::new(), file.package.clone(), format!("file {index}")] {
            for known in self.classes.keys().filter(|k| k.0 == home) {
                short.insert(known.1.clone(), known.clone());
            }
        }
        packages.remove("");
        let spaces = self.named_spaces(index, file);
        let mut opened = Vec::new();
        for (at, path) in &file.opened {
            let (package, name) = split(path);
            let known = if package.is_empty() { spaces.get(&name) } else { self.spaces.get(&(package, name)) };
            match known {
                Some(namespace) => opened.push(*namespace),
                None => {
                    let message = format!("there is no namespace called {path}");
                    self.faults.push((index, Fault { at: *at, message }));
                }
            }
        }
        let abc = &mut self.abc;
        let mut namespaces = vec![
            abc.namespace(abc::PRIVATE, &format!("file {index}")),
            abc.namespace(abc::PUBLIC, ""),
            abc.namespace(abc::INTERNAL, &file.package),
            abc.namespace(abc::PUBLIC, &file.package),
            abc.namespace(abc::INTERNAL, ""),
            abc.namespace(abc::NAMESPACE, AS3),
        ];
        let imported: Vec<String> = file.imports.iter().map(|i| split(i).0).collect();
        namespaces.extend(imported.iter().map(|p| abc.namespace(abc::PUBLIC, p)));
        namespaces.extend(opened);
        let mut seen = HashSet::new();
        namespaces.retain(|n| seen.insert(*n));
        let set = abc.set(&namespaces);
        let starts = text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(at, _)| at + 1);
        Scope {
            file: index,
            file_name: abc.string(name),
            lines: Rc::new(std::iter::once(0).chain(starts).collect()),
            short,
            packages,
            has_wildcards: !wildcards.is_empty(),
            namespaces,
            set,
            super_set: set,
            spaces,
            owner: None,
            constants: HashSet::new(),
        }
    }

    /// Package and name of a class as written in a file.
    fn find_class(&self, scope: &Scope, path: &str) -> Name {
        match scope.short.get(path) {
            Some(name) if !path.contains('.') => name.clone(),
            _ => split(path),
        }
    }

    fn class_name(&mut self, scope: &Scope, path: &str) -> u32 {
        let name = self.find_class(scope, path);
        if let Some(known) = self.classes.get(&name) {
            return self.abc.name(known.namespace, &name.1);
        }
        let is_short = !path.contains('.') && !scope.short.contains_key(path);
        if is_short && scope.has_wildcards && !TOP_CLASSES.contains(&path) {
            return self.abc.name_in(scope.set, path);
        }
        let package = if path == "Vector" { VECTOR } else { &name.0 };
        let namespace = self.abc.namespace(abc::PUBLIC, package);
        self.abc.name(namespace, &name.1)
    }

    /// The constant for a type. 0 stands for any.
    fn type_name(&mut self, scope: &Scope, kind: &Type) -> u32 {
        match kind {
            Type::Any => 0,
            Type::Void => self.class_name(scope, "void"),
            Type::Name(path) => self.class_name(scope, path),
            Type::Vector(inner) => {
                let base = self.class_name(scope, "Vector");
                let inner = self.type_name(scope, inner);
                self.abc.generic(base, inner)
            }
        }
    }

    fn fault(&mut self, scope: &Scope, at: usize, message: impl Into<String>) {
        self.faults.push((scope.file, Fault { at, message: message.into() }));
    }

    /// The namespace of something declared in a file or, if `scope` has one, a class.
    fn access(&mut self, scope: &Scope, at: usize, attributes: &Attributes, package: &str) -> u32 {
        if let Some(space) = &attributes.space {
            if let Some(namespace) = scope.spaces.get(space) {
                return *namespace;
            }
            self.fault(scope, at, format!("there is no namespace called {space}"));
        }
        match (attributes.access, &scope.owner) {
            (Access::Public, None) => self.abc.namespace(abc::PUBLIC, package),
            (Access::Public, _) => self.abc.namespace(abc::PUBLIC, ""),
            (Access::Internal, None) => self.abc.namespace(abc::INTERNAL, package),
            (Access::Internal, Some((package, _))) => self.abc.namespace(abc::INTERNAL, package),
            (Access::Private, Some((_, class))) => self.abc.namespace(abc::PRIVATE, class),
            (Access::Protected, Some((_, class))) => {
                let kind = if attributes.is_static { abc::STATIC_PROTECTED } else { abc::PROTECTED };
                self.abc.namespace(kind, class)
            }
            (Access::Private | Access::Protected, None) => scope.namespaces[0],
        }
    }

    // ----- Scripts and classes -----

    fn script(&mut self, scope: &Scope, file: &File) {
        let mut traits = Vec::new();
        let package = |in_package: bool| if in_package { file.package.as_str() } else { "" };
        for space in &file.spaces {
            let Some(namespace) = scope.spaces.get(&space.item.name) else { continue };
            let access = self.access(scope, space.item.at, &space.attributes, package(space.in_package));
            let type_name = self.class_name(scope, "Namespace");
            let value = (abc::NAMESPACE, *namespace);
            let kind = TraitKind::Slot { id: 0, type_name, constant: true, value };
            let name = self.abc.name(access, &space.item.name);
            traits.retain(|t: &Trait| t.name != name);
            traits.push(Trait { name, is_final: false, is_override: false, kind });
        }
        for variable in &file.variables {
            let (name, kind, constant) = &variable.item;
            let access = self.access(scope, 0, &variable.attributes, package(variable.in_package));
            let type_name = self.type_name(scope, kind);
            let kind = TraitKind::Slot { id: 0, type_name, constant: *constant, value: (0, 0) };
            traits.push(Trait { name: self.abc.name(access, name), is_final: false, is_override: false, kind });
        }
        // Functions outside of packages are values, so `new` works on them.
        let mut values: Vec<(u32, &Function)> = Vec::new();
        for function in &file.functions {
            let at = function.item.at;
            let access = self.access(scope, at, &function.attributes, package(function.in_package));
            let name = self.abc.name(access, &function.item.name);
            // A later function replaces an earlier one with the same name.
            values.retain(|v| v.0 != name);
            let kind = if function.in_package {
                traits.retain(|t: &Trait| t.name != name);
                TraitKind::Method(self.function(scope, &function.item, Role::Method))
            } else {
                values.push((name, function.item.as_ref()));
                if traits.iter().any(|t| t.name == name) {
                    continue;
                }
                TraitKind::Slot { id: 0, type_name: 0, constant: false, value: (0, 0) }
            };
            traits.push(Trait { name, is_final: false, is_override: false, kind });
        }
        // Base classes in the same file go first.
        let mut waiting: Vec<&Class> = file.classes.iter().collect();
        let mut classes = Vec::new();
        while !waiting.is_empty() {
            let names: HashSet<Name> = waiting.iter().map(|c| own_name(file, c, scope.file)).collect();
            let is_ready = |class: &&Class| {
                let known = self.classes.get(&own_name(file, class, scope.file));
                !known.and_then(|k| k.base.as_ref()).is_some_and(|b| names.contains(b))
            };
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.iter().copied().partition(is_ready);
            if ready.is_empty() {
                self.fault(scope, rest[0].at, "these classes extend each other");
                return;
            }
            classes.extend(ready);
            waiting = rest;
        }
        let mut made = Vec::new();
        for class in classes {
            let index = self.class(scope, file, class);
            let kind = TraitKind::Class(index);
            traits.push(Trait { name: self.abc.classes[index as usize].name, is_final: false, is_override: false, kind });
            made.push((index, class));
        }
        let facts = Facts::default();
        let mut body = Body::new(self, scope, 1, &Type::Any, &facts);
        body.start(true, &[], None);
        for (name, function) in values {
            body.code.load(0);
            body.new_function(function);
            body.code.op_with(0x61, &[name], -2);
        }
        for (index, class) in made {
            body.make_class(index, own_name(file, class, scope.file), class.is_interface);
        }
        body.in_constructor = true;
        body.statements(&file.statements);
        let body = body.finish();
        let method = self.add_method(0, Vec::new(), 0, Vec::new(), 0, Some(body));
        self.abc.scripts.push(abc::Script { method, traits });
    }

    fn add_method(
        &mut self,
        name: u32,
        parameters: Vec<u32>,
        result: u32,
        defaults: Vec<Constant>,
        flags: u8,
        body: Option<abc::Body>,
    ) -> u32 {
        self.abc.methods.push(abc::Method { name, parameters, result, defaults, flags, body });
        self.abc.methods.len() as u32 - 1
    }

    /// The classes that one extends, nearest first.
    fn bases(&self, name: &Name) -> Vec<Name> {
        let mut out: Vec<Name> = Vec::new();
        let mut current = name.clone();
        loop {
            let next = match self.classes.get(&current) {
                Some(known) => known.base.clone(),
                None => {
                    let path = join(&current);
                    let base = BUILT_IN_BASES.iter().find(|(class, _)| *class == path).map(|(_, base)| split(base));
                    base.or_else(|| (path != "Object").then(|| split("Object")))
                }
            };
            match next {
                Some(next) if !out.contains(&next) && next != *name => {
                    out.push(next.clone());
                    current = next;
                }
                _ => return out,
            }
        }
    }

    fn exact_name(&mut self, scope: &Scope, name: &Name) -> u32 {
        let is_known = self.classes.contains_key(name) || TOP_CLASSES.contains(&name.1.as_str());
        if name.0.is_empty() && scope.has_wildcards && !is_known {
            // It is in one of the imported packages, but only the player knows which.
            return self.abc.name_in(scope.set, &name.1);
        }
        let namespace = match self.classes.get(name) {
            Some(known) => known.namespace,
            None => self.abc.namespace(abc::PUBLIC, &name.0),
        };
        self.abc.name(namespace, &name.1)
    }

    fn class(&mut self, outer: &Scope, file: &File, class: &Class) -> u32 {
        let name = own_name(file, class, outer.file);
        let full = format!("{}:{}", name.0, name.1);
        let bases = self.bases(&name);
        let package = file.package.as_str();
        let package = if class.in_package { package } else { "" };
        let mut namespaces = vec![
            self.abc.namespace(abc::PRIVATE, &full),
            self.abc.namespace(abc::PROTECTED, &full),
            self.abc.namespace(abc::STATIC_PROTECTED, &full),
        ];
        for base in bases.iter().filter(|b| self.classes.contains_key(b)) {
            namespaces.push(self.abc.namespace(abc::STATIC_PROTECTED, &format!("{}:{}", base.0, base.1)));
        }
        let mut constants = HashSet::new();
        for member in &class.members {
            if let Member::Variable { constant: true, variable, .. } = member {
                constants.insert(variable.name.clone());
            }
        }
        namespaces.extend(&outer.namespaces);
        let mut with_bases = namespaces.clone();
        for base in &bases {
            with_bases.push(self.abc.namespace(abc::PROTECTED, &format!("{}:{}", base.0, base.1)));
        }
        let scope = Scope {
            file: outer.file,
            file_name: outer.file_name,
            lines: outer.lines.clone(),
            short: outer.short.clone(),
            packages: outer.packages.clone(),
            has_wildcards: outer.has_wildcards,
            set: self.abc.set(&namespaces),
            super_set: self.abc.set(&with_bases),
            spaces: outer.spaces.clone(),
            owner: Some((package.into(), full.clone())),
            namespaces,
            constants,
        };
        let scope = &scope;

        // One list for objects and one for the class itself.
        let mut traits: [Vec<Trait>; 2] = Default::default();
        let mut constructor = None;
        for member in &class.members {
            let (attributes, name, at, kind) = match member {
                Member::Variable { attributes, constant, variable } => {
                    let type_name = self.type_name(scope, &variable.kind);
                    let kind = TraitKind::Slot { id: 0, type_name, constant: *constant, value: (0, 0) };
                    (attributes, &variable.name, variable.at, kind)
                }
                Member::Function { attributes, accessor, function } => {
                    if function.name == class.name && *accessor == Accessor::None && !attributes.is_static {
                        constructor = Some(function.clone());
                        continue;
                    }
                    let method = self.function(scope, function, Role::Method);
                    let kind = match accessor {
                        Accessor::None => TraitKind::Method(method),
                        Accessor::Get => TraitKind::Getter(method),
                        Accessor::Set => TraitKind::Setter(method),
                    };
                    (attributes, &function.name, function.at, kind)
                }
                Member::Statement(_) => continue,
            };
            let access = self.access(scope, at, attributes, package);
            let id = self.abc.name(access, name);
            let list = &mut traits[attributes.is_static as usize];
            let group = |kind: &TraitKind| match kind {
                TraitKind::Getter(_) => 1,
                TraitKind::Setter(_) => 2,
                _ => 3,
            };
            if list.iter().any(|t| t.name == id && group(&t.kind) & group(&kind) != 0) {
                self.fault(scope, at, format!("{name} is declared twice in {}", class.name));
            }
            list.push(Trait { name: id, is_final: attributes.is_final, is_override: attributes.is_override, kind });
        }

        let init = Role::Constructor(class);
        let constructor = match constructor {
            _ if class.is_interface => self.add_method(0, Vec::new(), 0, Vec::new(), 0, None),
            Some(function) => self.function(scope, &function, init),
            None => {
                let function = Function {
                    at: class.at,
                    name: class.name.clone(),
                    parameters: Vec::new(),
                    rest: None,
                    result: Type::Any,
                    body: Some(Vec::new()),
                    facts: Facts::default(),
                };
                self.function(scope, &function, init)
            }
        };
        let mut body = Body::new(self, scope, 1, &Type::Any, &class.facts);
        body.start(true, &[], None);
        body.in_constructor = true;
        // Its name leads nowhere until this code is done.
        body.locals.insert(0, (class.name.clone(), Spot::Register(0), Type::Any));
        for member in &class.members {
            match member {
                Member::Variable { attributes, variable, .. } if attributes.is_static => {
                    body.set_member(attributes, variable);
                }
                Member::Statement(statement) => body.statement(statement),
                _ => {}
            }
        }
        let body = body.finish();
        let class_constructor = self.add_method(0, Vec::new(), 0, Vec::new(), 0, Some(body));

        let base = if class.is_interface { 0 } else { bases.first().map_or(0, |b| self.exact_name(scope, b)) };
        let interfaces = class.interfaces.iter().map(|i| self.class_name(scope, i)).collect();
        let attributes = &class.attributes;
        let flags = !attributes.is_dynamic as u8
            | (attributes.is_final as u8) << 1
            | (class.is_interface as u8) << 2
            | (!class.is_interface as u8) << 3;
        let [traits, class_traits] = traits;
        let made = abc::Class {
            name: self.exact_name(scope, &name),
            base,
            flags,
            protected: self.abc.namespace(abc::PROTECTED, &full),
            interfaces,
            constructor,
            traits,
            class_constructor,
            class_traits,
        };
        self.abc.classes.push(made);
        self.abc.classes.len() as u32 - 1
    }

    /// Compiles a function and returns its number.
    fn function(&mut self, scope: &Scope, function: &Function, role: Role) -> u32 {
        let parameters: Vec<u32> = function.parameters.iter().map(|p| self.type_name(scope, &p.kind)).collect();
        let mut defaults = Vec::new();
        for parameter in &function.parameters {
            match &parameter.default {
                Some(value) => match self.constant(value, &parameter.kind) {
                    Some(constant) => defaults.push(constant),
                    None => self.fault(scope, value.at, "a default value has to be a plain number, text, true, false or null"),
                },
                None if !defaults.is_empty() => {
                    self.fault(scope, function.at, format!("{} needs a default value too", parameter.name));
                }
                None => {}
            }
        }
        let name = self.abc.string(&function.name);
        let is_constructor = matches!(role, Role::Constructor(_));
        let result = if is_constructor { 0 } else { self.type_name(scope, &function.result) };
        let facts = &function.facts;
        let extra = if function.rest.is_some() {
            4
        } else if facts.uses_arguments {
            1
        } else {
            0
        };
        let flags = extra | if facts.shares_variables { 2 } else { 0 };
        let body = function.body.as_ref().map(|statements| {
            let registers = 1 + function.parameters.len() as u32 + (extra != 0) as u32;
            let mut body = Body::new(self, scope, registers, &function.result, facts);
            let last = function.rest.as_deref().or(facts.uses_arguments.then_some("arguments"));
            body.start(!matches!(role, Role::Closure), &function.parameters, last);
            if let Role::Constructor(class) = role {
                body.in_constructor = true;
                for member in &class.members {
                    if let Member::Variable { attributes, variable, .. } = member
                        && !attributes.is_static
                    {
                        body.set_member(attributes, variable);
                    }
                }
                if !facts.calls_super {
                    body.code.load(0);
                    body.code.op_with(0x49, &[0], -1);
                }
            }
            body.statements(statements);
            body.finish()
        });
        self.add_method(name, parameters, result, defaults, flags, body)
    }

    /// A value that can be stored without running code.
    fn constant(&mut self, value: &Node, kind: &Type) -> Option<Constant> {
        let is = |name: &str| *kind == Type::Name(name.into());
        Some(match &value.kind {
            Expr::Number(n) if is("uint") && *n >= 0.0 => (4, self.abc.uint(*n as u32)),
            Expr::Number(n) if n.fract() == 0.0 && n.abs() < 2e9 && !is("Number") => (3, self.abc.int(*n as i32)),
            Expr::Number(n) => (6, self.abc.double(*n)),
            Expr::Text(text) => (1, self.abc.string(text)),
            Expr::Bool(true) => (0x0B, 0x0B),
            Expr::Bool(false) => (0x0A, 0x0A),
            Expr::Null => (0x0C, 0x0C),
            Expr::Unary("void", _) => (0, 0),
            Expr::Name(name) if name == "undefined" => (0, 0),
            Expr::Name(name) if name == "NaN" => (6, self.abc.double(f64::NAN)),
            Expr::Name(name) if name == "Infinity" => (6, self.abc.double(f64::INFINITY)),
            Expr::Unary("-", inner) if matches!(&inner.kind, Expr::Name(n) if n == "Infinity") => {
                (6, self.abc.double(f64::NEG_INFINITY))
            }
            Expr::Member(class, name) => {
                let Expr::Name(class) = &class.kind else { return None };
                match (class.as_str(), name.as_str()) {
                    ("int", "MAX_VALUE") => (3, self.abc.int(i32::MAX)),
                    ("int", "MIN_VALUE") => (3, self.abc.int(i32::MIN)),
                    ("uint", "MAX_VALUE") => (4, self.abc.uint(u32::MAX)),
                    ("Number", "MAX_VALUE") => (6, self.abc.double(f64::MAX)),
                    ("Number", "NaN") => (6, self.abc.double(f64::NAN)),
                    ("Number", "POSITIVE_INFINITY") => (6, self.abc.double(f64::INFINITY)),
                    ("Number", "NEGATIVE_INFINITY") => (6, self.abc.double(f64::NEG_INFINITY)),
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
enum Role<'a> {
    Method,
    Constructor(&'a Class),
    /// A function inside another one.
    Closure,
}

/// Where a variable is.
#[derive(Clone)]
enum Spot {
    Register(u32),
    /// In an object that functions inside this one can see too: the register
    /// with the object, and the slot.
    Slot(u32, u32),
}

type Local = (String, Spot, Type);

/// What `break`, `continue` and `return` have to get out of.
enum Around<'a> {
    Loop {
        names: Vec<String>,
        end: Label,
        next: Option<Label>,
        scopes: usize,
        /// A block with a name, which only ends when asked by that name.
        is_block: bool,
    },
    Try {
        finally: Option<&'a [Statement]>,
        /// Parts of the code that it does not cover.
        gaps: Vec<(u32, u32)>,
        scopes: usize,
        locals: usize,
    },
}

#[derive(Clone, Copy)]
enum Change<'a> {
    Set(&'a Node),
    With(&'static str, &'a Node),
    Step { up: bool, before: bool },
}

struct Body<'a> {
    program: &'a mut Program,
    scope: &'a Scope,
    code: Code,
    facts: &'a Facts,
    result: Type,
    locals: Vec<Local>,
    traits: Vec<Trait>,
    around: Vec<Around<'a>>,
    /// Registers with the objects on the scope stack.
    scopes: Vec<u32>,
    /// Names given to the next loop.
    names: Vec<String>,
    /// Registers with the objects of `with` statements.
    withs: Vec<u32>,
    /// How many of those we are in. Any name can mean something else there.
    within: usize,
    in_constructor: bool,
    line: usize,
}

impl<'a> Body<'a> {
    fn new(program: &'a mut Program, scope: &'a Scope, registers: u32, result: &Type, facts: &'a Facts) -> Self {
        Self {
            program,
            scope,
            code: Code::new(registers),
            facts,
            result: result.clone(),
            locals: Vec::new(),
            traits: Vec::new(),
            around: Vec::new(),
            scopes: Vec::new(),
            names: Vec::new(),
            withs: Vec::new(),
            within: 0,
            in_constructor: false,
            line: 0,
        }
    }

    /// Prepares the variables. `last` is the name of the list of arguments.
    fn start(&mut self, has_this: bool, parameters: &[Parameter], last: Option<&str>) {
        self.code.op_with(0xF1, &[self.scope.file_name], 0);
        if has_this {
            self.code.load(0);
            self.code.push_scope();
            self.scopes.push(0);
        }
        let mut given: Vec<(String, Type)> =
            parameters.iter().map(|p| (p.name.clone(), p.kind.clone())).collect();
        given.extend(last.map(|name| (name.to_string(), Type::Name("Array".into()))));
        let facts = self.facts;
        if !facts.shares_variables {
            for (index, (name, kind)) in given.into_iter().enumerate() {
                self.locals.push((name, Spot::Register(index as u32 + 1), kind));
            }
            for (name, kind) in &facts.variables {
                if self.local(name).is_none() {
                    let register = self.code.local();
                    self.default_value(kind);
                    self.code.store(register);
                    self.locals.push((name.clone(), Spot::Register(register), kind.clone()));
                }
            }
            return;
        }
        let object = self.code.local();
        self.code.op(0x57, 1);
        self.code.op(0x2A, 1);
        self.code.store(object);
        self.code.push_scope();
        self.scopes.push(object);
        let public = self.program.abc.namespace(abc::PUBLIC, "");
        let functions = facts.functions.iter().map(|f| (f.name.clone(), Type::Any));
        let count = given.len();
        let variables = facts.variables.iter().cloned();
        for (index, (name, kind)) in given.into_iter().chain(functions).chain(variables).enumerate() {
            if self.local(&name).is_some() && index >= count {
                continue;
            }
            let slot = self.traits.len() as u32 + 1;
            let type_name = self.program.type_name(self.scope, &kind);
            let trait_name = self.program.abc.name(public, &name);
            let slot_kind = TraitKind::Slot { id: slot, type_name, constant: false, value: (0, 0) };
            self.traits.push(Trait { name: trait_name, is_final: false, is_override: false, kind: slot_kind });
            self.locals.push((name, Spot::Slot(object, slot), kind));
            if index < count {
                self.code.load(object);
                self.code.load(index as u32 + 1);
                self.code.op_with(0x6D, &[slot], -2);
            }
        }
        for function in &facts.functions {
            if let Some((Spot::Slot(object, slot), _)) = self.local(&function.name) {
                self.code.load(object);
                self.new_function(function);
                self.code.op_with(0x6D, &[slot], -2);
            }
        }
    }

    fn finish(mut self) -> abc::Body {
        self.code.op(0x47, 0);
        self.code.finish();
        let code = self.code;
        abc::Body {
            stack: code.most_stack.max(0) as u32 + 1,
            locals: code.locals,
            scopes: code.most_scopes + 1,
            code: code.bytes,
            exceptions: code.exceptions,
            traits: self.traits,
        }
    }

    // ----- Small helpers -----

    fn local(&self, name: &str) -> Option<(Spot, Type)> {
        if self.within > 0 {
            return None;
        }
        self.locals.iter().rev().find(|l| l.0 == name).map(|l| (l.1.clone(), l.2.clone()))
    }

    fn fault(&mut self, at: usize, message: impl Into<String>) {
        self.program.fault(self.scope, at, message);
    }

    fn mark_line(&mut self, at: usize) {
        let line = self.scope.lines.partition_point(|start| *start <= at);
        if line != self.line {
            self.line = line;
            self.code.op_with(0xF0, &[line as u32], 0);
        }
    }

    fn name(&mut self, name: &str) -> u32 {
        self.program.abc.name_in(self.scope.set, name)
    }

    fn late_name(&mut self) -> u32 {
        self.program.abc.late_name(self.scope.set)
    }

    /// A name for use after `super.`.
    fn super_name(&mut self, name: &str) -> u32 {
        self.program.abc.name_in(self.scope.super_set, name)
    }

    fn text(&mut self, text: &str) {
        let index = self.program.abc.string(text);
        self.code.op_with(0x2C, &[index], 1);
    }

    fn number(&mut self, value: f64) {
        let is_whole = value.fract() == 0.0 && !(value == 0.0 && value.is_sign_negative());
        if is_whole && (-128.0..128.0).contains(&value) {
            self.code.push_byte(value as i8);
        } else if is_whole && value >= i32::MIN as f64 && value <= i32::MAX as f64 {
            let index = self.program.abc.int(value as i32);
            self.code.op_with(0x2D, &[index], 1);
        } else if is_whole && value > 0.0 && value <= u32::MAX as f64 {
            let index = self.program.abc.uint(value as u32);
            self.code.op_with(0x2E, &[index], 1);
        } else {
            let index = self.program.abc.double(value);
            self.code.op_with(0x2F, &[index], 1);
        }
    }

    fn default_value(&mut self, kind: &Type) {
        let name = match kind {
            Type::Any | Type::Void => {
                self.code.op(0x21, 1);
                self.code.op(0x82, 0);
                return;
            }
            Type::Name(name) => name.as_str(),
            Type::Vector(_) => "",
        };
        match name {
            "int" | "uint" => {
                self.code.push_byte(0);
                self.convert(kind);
            }
            "Number" => self.code.op(0x28, 1),
            "Boolean" => self.code.op(0x27, 1),
            _ => {
                self.code.op(0x20, 1);
                self.convert(kind);
            }
        }
    }

    /// Makes the top of the stack fit a type.
    fn convert(&mut self, kind: &Type) {
        let code = match kind {
            Type::Any => 0x82,
            Type::Void => return,
            Type::Name(name) => match name.as_str() {
                "int" => 0x73,
                "uint" => 0x74,
                "Number" => 0x75,
                "Boolean" => 0x76,
                "String" => 0x85,
                "Object" => 0x89,
                _ => 0x80,
            },
            Type::Vector(_) => 0x80,
        };
        if code == 0x80 {
            let name = self.program.type_name(self.scope, kind);
            self.code.op_with(code, &[name], 0);
        } else {
            self.code.op(code, 0);
        }
    }

    fn new_function(&mut self, function: &Function) {
        let method = self.program.function(self.scope, function, Role::Closure);
        self.code.op_with(0x40, &[method], 1);
    }

    /// A function that can call itself by a name only it knows.
    fn named_function(&mut self, function: &Function) {
        let (names, made) = (self.code.local(), self.code.local());
        self.code.op_with(0x55, &[0], 1);
        self.code.op(0x2A, 1);
        self.code.store(names);
        self.code.push_with();
        self.new_function(function);
        self.code.store(made);
        self.code.pop_scope();
        self.code.load(names);
        self.code.load(made);
        let public = self.program.abc.namespace(abc::PUBLIC, "");
        let name = self.program.abc.name(public, &function.name);
        self.code.op_with(0x61, &[name], -2);
        self.code.load(made);
    }

    /// Sets a class member to the value it was declared with.
    fn set_member(&mut self, attributes: &Attributes, variable: &'a Variable) {
        if let Some(value) = &variable.value {
            self.mark_line(variable.at);
            self.code.load(0);
            self.value(value);
            let access = self.program.access(self.scope, variable.at, attributes, "");
            let name = self.program.abc.name(access, &variable.name);
            self.code.op_with(0x68, &[name], -2);
        }
    }

    fn make_class(&mut self, index: u32, name: Name, is_interface: bool) {
        let bases = if is_interface { Vec::new() } else { self.program.bases(&name) };
        self.code.op_with(0x65, &[0], 1);
        for base in bases.iter().rev() {
            let base = self.program.exact_name(self.scope, base);
            self.code.op_with(0x60, &[base], 1);
            self.code.push_scope();
        }
        match bases.first() {
            Some(base) => {
                let base = self.program.exact_name(self.scope, base);
                self.code.op_with(0x60, &[base], 1);
            }
            None => self.code.op(0x20, 1),
        }
        self.code.op_with(0x58, &[index], 0);
        for _ in &bases {
            self.code.pop_scope();
        }
        let name = self.program.exact_name(self.scope, &name);
        self.code.op_with(0x68, &[name], -2);
    }

    // ----- Statements -----

    fn statements(&mut self, list: &'a [Statement]) {
        list.iter().for_each(|s| self.statement(s));
    }

    fn statement(&mut self, statement: &'a Statement) {
        self.mark_line(statement.at);
        match &statement.kind {
            Action::Nothing => {}
            Action::Expression(value) => self.effect(value),
            Action::Variables(list) => {
                for variable in list {
                    if let Some(value) = &variable.value {
                        self.set_name(&variable.name, Change::Set(value), false, true);
                    }
                }
            }
            Action::Block(list) => self.statements(list),
            Action::If(test, then, other) => {
                let no = self.code.label();
                self.branch(test, no, false);
                self.statement(then);
                if let Some(other) = other {
                    let end = self.code.label();
                    self.code.jump(0x10, end, 0);
                    self.code.place(no);
                    self.statement(other);
                    self.code.place(end);
                } else {
                    self.code.place(no);
                }
            }
            Action::While(test, body) => self.repeat(Some(test), None, body, true),
            Action::Do(body, test) => self.repeat(Some(test), None, body, false),
            Action::For { start, test, next, body } => {
                let names = std::mem::take(&mut self.names);
                if let Some(start) = start {
                    self.statement(start);
                }
                self.names = names;
                self.repeat(test.as_ref(), next.as_ref(), body, true);
            }
            Action::ForIn { each, target, object, body } => self.for_in(*each, target, object, body),
            Action::Return(value) => self.leave_function(value.as_ref()),
            Action::Break(name) => self.leave_loop(statement.at, name.as_deref(), false),
            Action::Continue(name) => self.leave_loop(statement.at, name.as_deref(), true),
            Action::Throw(value) => {
                self.value(value);
                self.code.stop(0x03, 1);
            }
            Action::Try { body, catches, finally } => self.try_block(body, catches, finally.as_deref()),
            Action::Switch(value, cases) => self.switch(value, cases),
            Action::Label(name, body) => {
                self.names.push(name.clone());
                if matches!(
                    body.kind,
                    Action::While(..) | Action::Do(..) | Action::For { .. } | Action::ForIn { .. } | Action::Label(..)
                        | Action::Switch(..)
                ) {
                    self.statement(body);
                } else {
                    let end = self.code.label();
                    self.enter_loop(end, None, true);
                    self.statement(body);
                    self.around.pop();
                    self.code.place(end);
                }
                self.names.clear();
            }
            Action::With(object, body) => {
                let register = self.code.local();
                self.value(object);
                self.code.op(0x2A, 1);
                self.code.store(register);
                self.code.push_with();
                self.scopes.push(register);
                self.withs.push(register);
                self.within += 1;
                self.statement(body);
                self.within -= 1;
                self.code.pop_scope();
                self.scopes.pop();
            }
        }
    }

    fn enter_loop(&mut self, end: Label, next: Option<Label>, is_block: bool) {
        let names = std::mem::take(&mut self.names);
        self.around.push(Around::Loop { names, end, next, scopes: self.scopes.len(), is_block });
    }

    fn repeat(&mut self, test: Option<&'a Node>, step: Option<&'a Node>, body: &'a Statement, test_first: bool) {
        let [top, next, check, end] = [(); 4].map(|_| self.code.label());
        self.enter_loop(end, Some(next), false);
        if test_first && test.is_some() {
            self.code.jump(0x10, check, 0);
        }
        self.code.place_loop(top);
        self.statement(body);
        self.around.pop();
        self.code.place(next);
        if let Some(step) = step {
            self.effect(step);
        }
        self.code.place(check);
        match test {
            Some(test) => self.branch(test, top, true),
            None => self.code.jump(0x10, top, 0),
        }
        self.code.place(end);
    }

    fn for_in(&mut self, each: bool, target: &'a Node, object: &'a Node, body: &'a Statement) {
        let [top, next, end] = [(); 3].map(|_| self.code.label());
        let (list, index, value) = (self.code.local(), self.code.local(), self.code.local());
        self.value(object);
        self.code.op(0x82, 0);
        self.code.store(list);
        self.code.push_byte(0);
        self.code.op(0x73, 0);
        self.code.store(index);
        self.enter_loop(end, Some(next), false);
        self.code.jump(0x10, next, 0);
        self.code.place_loop(top);
        self.code.load(list);
        self.code.load(index);
        self.code.op(if each { 0x23 } else { 0x1E }, -1);
        self.code.store(value);
        self.store_register(target, value);
        self.statement(body);
        self.around.pop();
        self.code.place(next);
        self.code.op_with(0x32, &[list, index], 1);
        self.code.jump(0x11, top, 1);
        self.code.place(end);
    }

    /// Gives a variable or property the value in a register.
    fn store_register(&mut self, target: &'a Node, value: u32) {
        match &target.kind {
            Expr::Name(name) => match self.local(name) {
                Some((Spot::Register(register), kind)) => {
                    self.code.load(value);
                    self.convert(&kind);
                    self.code.store(register);
                }
                Some((Spot::Slot(object, slot), kind)) => {
                    self.code.load(object);
                    self.code.load(value);
                    self.convert(&kind);
                    self.code.op_with(0x6D, &[slot], -2);
                }
                None => {
                    let name = self.name(name);
                    self.code.op_with(0x5E, &[name], 1);
                    self.code.load(value);
                    self.code.op_with(0x61, &[name], -2);
                }
            },
            Expr::Member(object, name) => {
                self.value(object);
                self.code.load(value);
                let name = self.name(name);
                self.code.op_with(0x61, &[name], -2);
            }
            Expr::Index(..) | Expr::Qualified(..) => {
                let (name, extra) = self.place(target);
                self.code.load(value);
                self.code.op_with(0x61, &[name], -2 - extra);
            }
            _ => self.fault(target.at, "this cannot be given a value"),
        }
    }

    /// Puts the object of `object[index]` or `space::name` on the stack, and
    /// what its name still needs. Returns the name and how many values that is.
    fn place(&mut self, node: &'a Node) -> (u32, i32) {
        match &node.kind {
            Expr::Index(object, index) => {
                self.value(object);
                self.value(index);
                (self.late_name(), 1)
            }
            Expr::Qualified(object, space, key) => {
                let known = if self.local(space).is_some() { None } else { self.scope.spaces.get(space).copied() };
                let abc = &mut self.program.abc;
                let (name, extra) = match (known, key) {
                    (Some(namespace), Key::Word(word)) => (abc.name(namespace, word), 0),
                    (Some(namespace), Key::Value(_)) => {
                        let set = abc.set(&[namespace]);
                        (abc.late_name(set), 1)
                    }
                    (None, Key::Word(word)) => (abc.open_name(word), 1),
                    (None, Key::Value(_)) => (abc.late_open_name(), 2),
                };
                match object {
                    Some(object) if matches!(object.kind, Expr::Super) => self.code.load(0),
                    Some(object) => self.value(object),
                    None => {}
                }
                if known.is_none() {
                    match self.local(space) {
                        Some((spot, _)) => self.load_local(&spot),
                        None => {
                            let space = self.name(space);
                            self.code.op_with(0x60, &[space], 1);
                        }
                    }
                }
                if let Key::Value(value) = key {
                    self.value(value);
                }
                if object.is_none() {
                    // These are needed twice: to find the object and to use it.
                    let registers: Vec<u32> = (0..extra).map(|_| self.code.local()).collect();
                    registers.iter().rev().for_each(|r| self.code.store(*r));
                    registers.iter().for_each(|r| self.code.load(*r));
                    self.code.op_with(0x5D, &[name], 1 - extra);
                    registers.iter().for_each(|r| self.code.load(*r));
                }
                (name, extra)
            }
            _ => {
                self.value(node);
                (0, 0)
            }
        }
    }

    fn switch(&mut self, value: &'a Node, cases: &'a [(Option<Node>, Vec<Statement>)]) {
        let end = self.code.label();
        let register = self.code.local();
        self.value(value);
        self.code.store(register);
        self.enter_loop(end, None, false);
        let labels: Vec<Label> = cases.iter().map(|_| self.code.label()).collect();
        let mut other = end;
        for ((test, _), label) in cases.iter().zip(&labels) {
            match test {
                Some(test) => {
                    self.code.load(register);
                    self.value(test);
                    self.code.jump(0x19, *label, 2);
                }
                None => other = *label,
            }
        }
        self.code.jump(0x10, other, 0);
        for ((_, body), label) in cases.iter().zip(&labels) {
            self.code.place(*label);
            self.statements(body);
        }
        self.around.pop();
        self.code.place(end);
    }

    /// Runs what has to happen on the way out of everything from `first` on.
    /// Pass the result to `close_gaps` after the jump.
    fn unwind(&mut self, first: usize) -> Vec<(usize, u32)> {
        let mut gaps = Vec::new();
        let scopes = self.scopes.clone();
        for index in (first..self.around.len()).rev() {
            let Around::Try { finally, scopes: depth, locals, .. } = &self.around[index] else { continue };
            let (finally, depth, locals) = (*finally, *depth, *locals);
            gaps.push((index, self.code.at()));
            self.pop_scopes(depth);
            if let Some(finally) = finally {
                let inner = self.around.split_off(index);
                let hidden = self.locals.split_off(locals);
                self.statements(finally);
                self.locals.extend(hidden);
                self.around.extend(inner);
            }
        }
        // Code after the jump still has all of them.
        self.scopes = scopes;
        gaps
    }

    fn close_gaps(&mut self, found: Vec<(usize, u32)>) {
        let end = self.code.at();
        for (index, start) in found {
            if let Some(Around::Try { gaps, .. }) = self.around.get_mut(index) {
                gaps.push((start, end));
            }
        }
    }

    fn pop_scopes(&mut self, depth: usize) {
        while self.scopes.len() > depth {
            self.code.pop_scope();
            self.scopes.pop();
        }
    }

    fn leave_function(&mut self, value: Option<&'a Node>) {
        let scopes = self.code.scopes;
        let is_busy = self.around.iter().any(|a| matches!(a, Around::Try { .. }));
        match value {
            Some(value) if self.result != Type::Void => {
                self.value(value);
                if is_busy {
                    let register = self.code.local();
                    self.code.store(register);
                    let gaps = self.unwind(0);
                    self.code.load(register);
                    self.code.stop(0x48, 1);
                    self.close_gaps(gaps);
                } else {
                    self.code.stop(0x48, 1);
                }
            }
            _ => {
                if let Some(value) = value {
                    self.effect(value);
                }
                let gaps = self.unwind(0);
                self.code.stop(0x47, 0);
                self.close_gaps(gaps);
            }
        }
        self.code.scopes = scopes;
    }

    fn leave_loop(&mut self, at: usize, wanted: Option<&str>, again: bool) {
        let found = self.around.iter().enumerate().rev().find_map(|(index, around)| {
            let Around::Loop { names, end, next, scopes, is_block } = around else { return None };
            let fits = match wanted {
                Some(wanted) => names.iter().any(|n| n == wanted),
                None => !is_block,
            };
            let label = if again { *next } else { Some(*end) };
            label.filter(|_| fits).map(|label| (index, label, *scopes))
        });
        let Some((index, label, depth)) = found else {
            let word = if again { "continue" } else { "break" };
            return self.fault(at, format!("there is no loop here for '{word}' to act on"));
        };
        let (scopes, count) = (self.scopes.clone(), self.code.scopes);
        let gaps = self.unwind(index);
        // `unwind` already took some of them off.
        self.scopes.truncate(self.code.scopes as usize);
        self.pop_scopes(depth);
        self.code.jump(0x10, label, 0);
        self.close_gaps(gaps);
        self.scopes = scopes;
        self.code.scopes = count;
    }

    fn restore_scopes(&mut self) {
        for register in self.scopes.clone() {
            self.code.load(register);
            if self.withs.contains(&register) {
                self.code.push_with();
            } else {
                self.code.push_scope();
            }
        }
    }

    /// Adds handler entries for a stretch of code without its gaps.
    fn cover(&mut self, range: (u32, u32), gaps: &[(u32, u32)], target: u32, type_name: u32, variable: u32) {
        let mut gaps = gaps.to_vec();
        gaps.sort_unstable();
        let mut from = range.0;
        for (start, end) in gaps.into_iter().chain([(range.1, range.1)]) {
            if start > from {
                self.code.exceptions.push(Exception { from, to: start, target, type_name, variable });
            }
            from = from.max(end);
        }
    }

    fn enter_try(&mut self, finally: Option<&'a [Statement]>) {
        let (scopes, locals) = (self.scopes.len(), self.locals.len());
        self.around.push(Around::Try { finally, gaps: Vec::new(), scopes, locals });
    }

    fn leave_try(&mut self) -> Vec<(u32, u32)> {
        match self.around.pop() {
            Some(Around::Try { gaps, .. }) => gaps,
            _ => Vec::new(),
        }
    }

    fn try_block(&mut self, body: &'a [Statement], catches: &'a [Catch], finally: Option<&'a [Statement]>) {
        let end = self.code.label();
        let from = self.code.at();
        self.enter_try(finally);
        self.statements(body);
        // Nothing here can fail, but an empty range is not allowed.
        self.code.op(0x02, 0);
        let to = self.code.at();
        let gaps = self.leave_try();
        self.after_try(finally, end);
        let mut covered = vec![((from, to), gaps.clone())];
        for catch in catches {
            let start = self.code.handler();
            let entry = self.code.exceptions.len() as u32;
            let type_name = self.program.type_name(self.scope, &catch.kind);
            let public = self.program.abc.namespace(abc::PUBLIC, "");
            let variable = self.program.abc.name(public, &catch.name);
            self.cover((from, to), &gaps, start, type_name, variable);
            self.enter_try(finally);
            self.restore_scopes();
            let object = self.code.local();
            self.code.op_with(0x5A, &[entry], 1);
            self.code.op(0x2A, 1);
            self.code.store(object);
            self.code.op(0x2A, 1);
            self.code.push_scope();
            self.scopes.push(object);
            self.code.op(0x2B, 0);
            self.code.op_with(0x6D, &[1], -2);
            self.locals.push((catch.name.clone(), Spot::Slot(object, 1), catch.kind.clone()));
            self.statements(&catch.body);
            self.locals.pop();
            self.code.pop_scope();
            self.scopes.pop();
            let stop = self.code.at();
            let gaps = self.leave_try();
            covered.push(((start, stop), gaps));
            self.after_try(finally, end);
        }
        if let Some(finally) = finally {
            let start = self.code.handler();
            for (range, gaps) in covered {
                self.cover(range, &gaps, start, 0, 0);
            }
            self.restore_scopes();
            let error = self.code.local();
            self.code.store(error);
            self.statements(finally);
            self.code.load(error);
            self.code.stop(0x03, 1);
        }
        self.code.place(end);
    }

    /// The normal way out of a `try` or `catch`.
    fn after_try(&mut self, finally: Option<&'a [Statement]>, end: Label) {
        if self.code.is_live {
            if let Some(finally) = finally {
                self.statements(finally);
            }
            self.code.jump(0x10, end, 0);
        }
    }

    // ----- Expressions -----

    /// Jumps if a condition is what `wanted` says.
    fn branch(&mut self, test: &'a Node, label: Label, wanted: bool) {
        self.mark_line(test.at);
        match &test.kind {
            Expr::Unary("!", inner) => self.branch(inner, label, !wanted),
            Expr::Binary(sign @ ("&&" | "||"), left, right) => {
                // One side can be enough to know the answer.
                if (*sign == "||") == wanted {
                    self.branch(left, label, wanted);
                    self.branch(right, label, wanted);
                } else {
                    let skip = self.code.label();
                    self.branch(left, skip, !wanted);
                    self.branch(right, label, wanted);
                    self.code.place(skip);
                }
            }
            Expr::Binary(sign @ ("<" | "<=" | ">" | ">=" | "==" | "!=" | "===" | "!=="), left, right) => {
                self.value(left);
                self.value(right);
                // "Not less" differs from "greater or equal" when one is NaN.
                let code = match (*sign, wanted) {
                    ("<", true) => 0x15,
                    ("<", false) => 0x0C,
                    ("<=", true) => 0x16,
                    ("<=", false) => 0x0D,
                    (">", true) => 0x17,
                    (">", false) => 0x0E,
                    (">=", true) => 0x18,
                    (">=", false) => 0x0F,
                    ("==", true) | ("!=", false) => 0x13,
                    ("==", false) | ("!=", true) => 0x14,
                    ("===", true) | ("!==", false) => 0x19,
                    _ => 0x1A,
                };
                self.code.jump(code, label, 2);
            }
            _ => {
                self.value(test);
                self.code.jump(if wanted { 0x11 } else { 0x12 }, label, 1);
            }
        }
    }

    /// Runs an expression without keeping its value.
    fn effect(&mut self, node: &'a Node) {
        match &node.kind {
            Expr::Assign(..) | Expr::Step { .. } | Expr::Call(..) => self.run(node, false),
            Expr::Comma(first, second) => {
                self.effect(first);
                self.effect(second);
            }
            _ => {
                self.value(node);
                self.code.op(0x29, -1);
            }
        }
    }

    /// Puts the value of an expression on the stack.
    fn value(&mut self, node: &'a Node) {
        self.run(node, true);
    }

    fn values(&mut self, list: &'a [Node]) -> u32 {
        list.iter().for_each(|n| self.value(n));
        list.len() as u32
    }

    /// The class meant by names with dots, such as `flash.geom.Point`.
    fn full_name(&mut self, node: &Node) -> Option<u32> {
        fn path(node: &Node, out: &mut Vec<String>) -> bool {
            match &node.kind {
                Expr::Name(name) => out.push(name.clone()),
                Expr::Member(object, name) if path(object, out) => out.push(name.clone()),
                _ => return false,
            }
            true
        }
        let mut parts = Vec::new();
        if !matches!(node.kind, Expr::Member(..)) || !path(node, &mut parts) || self.local(&parts[0]).is_some() {
            return None;
        }
        let name = parts.pop()?;
        let package = parts.join(".");
        self.scope.packages.contains(&package).then(|| self.program.exact_name(self.scope, &(package, name)))
    }

    fn load_local(&mut self, spot: &Spot) {
        match spot {
            Spot::Register(register) => self.code.load(*register),
            Spot::Slot(object, slot) => {
                self.code.load(*object);
                self.code.op_with(0x6C, &[*slot], 0);
            }
        }
    }

    fn vector_class(&mut self, kind: &Type) {
        let vector = self.program.class_name(self.scope, "Vector");
        self.code.op_with(0x60, &[vector], 1);
        match kind {
            Type::Any | Type::Void => self.code.op(0x20, 1),
            Type::Vector(inner) => self.vector_class(inner),
            Type::Name(_) => {
                let name = self.program.type_name(self.scope, kind);
                self.code.op_with(0x60, &[name], 1);
            }
        }
        self.code.op_with(0x53, &[1], -1);
    }

    /// Runs an expression. Leaves its value on the stack if `keep` is set, which
    /// it always is except for assignments, steps and calls.
    fn run(&mut self, node: &'a Node, keep: bool) {
        match &node.kind {
            Expr::Number(value) => self.number(*value),
            Expr::Text(text) => self.text(text),
            Expr::Bool(value) => self.code.op(if *value { 0x26 } else { 0x27 }, 1),
            Expr::Null => self.code.op(0x20, 1),
            Expr::This => self.code.load(0),
            Expr::Super => self.fault(node.at, "'super' cannot be used here"),
            Expr::Regex(pattern, flags) => {
                let name = self.program.class_name(self.scope, "RegExp");
                self.code.op_with(0x5D, &[name], 1);
                self.text(pattern);
                self.text(flags);
                self.code.op_with(0x4A, &[name, 2], -2);
            }
            Expr::Array(items) => {
                let count = self.values(items);
                self.code.op_with(0x56, &[count], 1 - count as i32);
            }
            Expr::Object(items) => {
                for (name, value) in items {
                    self.text(name);
                    self.value(value);
                }
                self.code.op_with(0x55, &[items.len() as u32], 1 - 2 * items.len() as i32);
            }
            Expr::Name(name) => match self.local(name) {
                Some((spot, _)) => self.load_local(&spot),
                None if name == "undefined" => self.code.op(0x21, 1),
                None => {
                    let name = self.name(name);
                    self.code.op_with(0x60, &[name], 1);
                }
            },
            Expr::Member(object, name) => {
                if let Some(name) = self.full_name(node) {
                    self.code.op_with(0x60, &[name], 1);
                } else if matches!(object.kind, Expr::Super) {
                    self.code.load(0);
                    let name = self.super_name(name);
                    self.code.op_with(0x04, &[name], 0);
                } else {
                    self.value(object);
                    let name = self.name(name);
                    self.code.op_with(0x66, &[name], 0);
                }
            }
            Expr::Index(..) | Expr::Qualified(..) => {
                let (name, extra) = self.place(node);
                self.code.op_with(if is_super(node) { 0x04 } else { 0x66 }, &[name], -extra);
            }
            Expr::Call(target, arguments) => self.call(target, arguments, keep),
            Expr::New(class, arguments) => self.construct(class, arguments),
            Expr::Vector(kind) => self.vector_class(kind),
            Expr::VectorOf(kind, items) => {
                self.vector_class(kind);
                self.number(items.len() as f64);
                self.code.op_with(0x42, &[1], -1);
                let name = self.late_name();
                for (index, item) in items.iter().enumerate() {
                    self.code.op(0x2A, 1);
                    self.number(index as f64);
                    self.value(item);
                    self.code.op_with(0x61, &[name], -3);
                }
            }
            Expr::Unary(sign, value) => self.unary(sign, value),
            Expr::Step { up, before, target } => {
                self.change(target, Change::Step { up: *up, before: *before }, keep);
            }
            Expr::Binary(sign, left, right) => self.binary(sign, left, right),
            Expr::Choice(test, yes, no) => {
                let [other, end] = [(); 2].map(|_| self.code.label());
                self.branch(test, other, false);
                self.value(yes);
                self.code.op(0x82, 0);
                self.code.jump(0x10, end, 0);
                self.code.place(other);
                self.value(no);
                self.code.op(0x82, 0);
                self.code.place(end);
            }
            Expr::Assign("", target, value) => self.change(target, Change::Set(value), keep),
            Expr::Assign(sign, target, value) => self.change(target, Change::With(sign, value), keep),
            Expr::Function(function) if function.name.is_empty() => self.new_function(function),
            Expr::Function(function) => self.named_function(function),
            Expr::Comma(first, second) => {
                self.effect(first);
                self.value(second);
            }
        }
    }

    fn unary(&mut self, sign: &str, value: &'a Node) {
        match (sign, &value.kind) {
            ("delete", Expr::Member(object, name)) => {
                self.value(object);
                let name = self.name(name);
                self.code.op_with(0x6A, &[name], 0);
            }
            ("delete", Expr::Index(..) | Expr::Qualified(..)) => {
                let (name, extra) = self.place(value);
                self.code.op_with(0x6A, &[name], -extra);
            }
            ("delete", _) => {
                self.effect(value);
                self.code.op(0x27, 1);
            }
            ("typeof", Expr::Name(name)) if self.local(name).is_none() => {
                // Asking about something that does not exist is not an error.
                let name = self.name(name);
                self.code.op_with(0x5E, &[name], 1);
                self.code.op_with(0x66, &[name], 0);
                self.code.op(0x95, 0);
            }
            ("void", _) => {
                self.effect(value);
                self.code.op(0x21, 1);
            }
            _ => {
                self.value(value);
                let code = match sign {
                    "-" => 0x90,
                    "+" => 0x75,
                    "!" => 0x96,
                    "~" => 0x97,
                    _ => 0x95,
                };
                self.code.op(code, 0);
            }
        }
    }

    fn binary(&mut self, sign: &str, left: &'a Node, right: &'a Node) {
        self.value(left);
        if matches!(sign, "&&" | "||") {
            let end = self.code.label();
            self.code.op(0x82, 0);
            self.code.op(0x2A, 1);
            self.code.jump(if sign == "&&" { 0x12 } else { 0x11 }, end, 1);
            self.code.op(0x29, -1);
            self.value(right);
            self.code.op(0x82, 0);
            self.code.place(end);
            return;
        }
        self.value(right);
        self.combine(sign);
    }

    /// Takes two values off the stack and puts the result on it.
    fn combine(&mut self, sign: &str) {
        let code = match sign {
            "+" => 0xA0,
            "-" => 0xA1,
            "*" => 0xA2,
            "/" => 0xA3,
            "%" => 0xA4,
            "<<" => 0xA5,
            ">>" => 0xA6,
            ">>>" => 0xA7,
            "&" => 0xA8,
            "|" => 0xA9,
            "^" => 0xAA,
            "==" | "!=" => 0xAB,
            "===" | "!==" => 0xAC,
            "<" => 0xAD,
            "<=" => 0xAE,
            ">" => 0xAF,
            ">=" => 0xB0,
            "instanceof" => 0xB1,
            "is" => 0xB3,
            "as" => 0x87,
            _ => 0xB4,
        };
        self.code.op(code, -1);
        if matches!(sign, "!=" | "!==") {
            self.code.op(0x96, 0);
        }
    }

    fn call(&mut self, target: &'a Node, arguments: &'a [Node], keep: bool) {
        self.mark_line(target.at);
        let count = arguments.len() as i32;
        let end = |body: &mut Self, name: u32| {
            let code = if keep { 0x46 } else { 0x4F };
            body.code.op_with(code, &[name, count as u32], keep as i32 - 1 - count);
        };
        if let Some(name) = self.full_name(target) {
            self.code.op_with(0x5D, &[name], 1);
            self.values(arguments);
            return end(self, name);
        }
        match &target.kind {
            Expr::Super => {
                self.code.load(0);
                self.values(arguments);
                self.code.op_with(0x49, &[count as u32], -1 - count);
                if keep {
                    self.code.op(0x21, 1);
                }
                return;
            }
            Expr::Name(name) if self.local(name).is_none() => {
                let name = self.name(name);
                self.code.op_with(0x5D, &[name], 1);
                self.values(arguments);
                return end(self, name);
            }
            Expr::Member(object, name) if matches!(object.kind, Expr::Super) => {
                self.code.load(0);
                self.values(arguments);
                let name = self.super_name(name);
                let code = if keep { 0x45 } else { 0x4E };
                self.code.op_with(code, &[name, count as u32], keep as i32 - 1 - count);
                return;
            }
            Expr::Member(object, name) => {
                self.value(object);
                self.values(arguments);
                let name = self.name(name);
                return end(self, name);
            }
            Expr::Qualified(..) => {
                let (name, extra) = self.place(target);
                self.values(arguments);
                let code = match (is_super(target), keep) {
                    (true, true) => 0x45,
                    (true, false) => 0x4E,
                    (false, true) => 0x46,
                    (false, false) => 0x4F,
                };
                self.code.op_with(code, &[name, count as u32], keep as i32 - 1 - count - extra);
                return;
            }
            Expr::Index(object, index) => {
                let register = self.code.local();
                self.value(object);
                self.code.op(0x2A, 1);
                self.code.store(register);
                self.value(index);
                let name = self.late_name();
                self.code.op_with(0x66, &[name], -1);
                self.code.load(register);
            }
            _ => {
                self.value(target);
                self.code.op(0x20, 1);
            }
        }
        self.values(arguments);
        self.code.op_with(0x41, &[count as u32], -1 - count);
        if !keep {
            self.code.op(0x29, -1);
        }
    }

    fn construct(&mut self, class: &'a Node, arguments: &'a [Node]) {
        self.mark_line(class.at);
        let count = arguments.len() as i32;
        let name = match &class.kind {
            Expr::Name(name) if self.local(name).is_none() => {
                // A property can have the same name as an imported class.
                let name = self.name(name);
                self.code.op_with(0x5D, &[name], 1);
                Some(name)
            }
            Expr::Member(object, name) => match self.full_name(class) {
                Some(name) => {
                    self.code.op_with(0x5D, &[name], 1);
                    Some(name)
                }
                None => {
                    self.value(object);
                    Some(self.name(name))
                }
            },
            _ => {
                self.value(class);
                None
            }
        };
        self.values(arguments);
        match name {
            Some(name) => self.code.op_with(0x4A, &[name, count as u32], -count),
            None => self.code.op_with(0x42, &[count as u32], -count),
        }
    }

    // ----- Giving things values -----

    /// With the old value on the stack where the change needs it, puts the new
    /// one there. Returns the register with the value from before a step.
    fn new_value(&mut self, change: Change<'a>, keep: bool) -> Option<u32> {
        match change {
            Change::Set(value) => self.value(value),
            Change::With(sign, value) => {
                self.value(value);
                self.combine(sign);
            }
            Change::Step { up, before } => {
                let mut old = None;
                if keep && !before {
                    let register = self.code.local();
                    self.code.op(0x75, 0);
                    self.code.op(0x2A, 1);
                    self.code.store(register);
                    old = Some(register);
                }
                self.code.op(if up { 0x91 } else { 0x93 }, 0);
                return old;
            }
        }
        None
    }

    /// Copies the value on the stack to a register if it is still needed.
    fn remember(&mut self, old: Option<u32>, keep: bool) -> Option<u32> {
        if !keep || old.is_some() {
            return old;
        }
        let register = self.code.local();
        self.code.op(0x2A, 1);
        self.code.store(register);
        Some(register)
    }

    fn change(&mut self, target: &'a Node, change: Change<'a>, keep: bool) {
        self.mark_line(target.at);
        if let Change::With(sign @ ("&&" | "||"), value) = change {
            // These only look at the second value if they have to.
            let end = self.code.label();
            self.value(target);
            self.code.op(0x82, 0);
            self.code.op(0x2A, 1);
            self.code.jump(if sign == "&&" { 0x12 } else { 0x11 }, end, 1);
            self.code.op(0x29, -1);
            self.change(target, Change::Set(value), true);
            self.code.op(0x82, 0);
            self.code.place(end);
            if !keep {
                self.code.op(0x29, -1);
            }
            return;
        }
        let needs_old = !matches!(change, Change::Set(_));
        match &target.kind {
            Expr::Name(name) => self.set_name(name, change, keep, false),
            Expr::Member(object, name) => {
                let is_super = matches!(object.kind, Expr::Super);
                let is_this = matches!(object.kind, Expr::This);
                if is_super {
                    self.code.load(0);
                } else {
                    self.value(object);
                }
                let id = if is_super { self.super_name(name) } else { self.name(name) };
                if needs_old {
                    self.code.op(0x2A, 1);
                    self.code.op_with(if is_super { 0x04 } else { 0x66 }, &[id], 0);
                }
                let old = self.new_value(change, keep);
                let kept = self.remember(old, keep);
                let code = if is_super {
                    0x05
                } else if self.in_constructor && is_this && self.scope.constants.contains(name) {
                    0x68
                } else {
                    0x61
                };
                self.code.op_with(code, &[id], -2);
                kept.into_iter().for_each(|register| self.code.load(register));
            }
            Expr::Index(..) | Expr::Qualified(..) => {
                let (get, set) = if is_super(target) { (0x04, 0x05) } else { (0x66, 0x61) };
                let (name, extra) = self.place(target);
                if needs_old {
                    let registers: Vec<u32> = (0..=extra).map(|_| self.code.local()).collect();
                    registers.iter().rev().for_each(|r| self.code.store(*r));
                    registers.iter().chain(&registers).for_each(|r| self.code.load(*r));
                    self.code.op_with(get, &[name], -extra);
                }
                let old = self.new_value(change, keep);
                let kept = self.remember(old, keep);
                self.code.op_with(set, &[name], -2 - extra);
                kept.into_iter().for_each(|register| self.code.load(register));
            }
            _ => self.fault(target.at, "this cannot be given a value"),
        }
    }

    /// `is_new` is set for declarations, the only way to give a constant its value.
    fn set_name(&mut self, name: &str, change: Change<'a>, keep: bool, is_new: bool) {
        let needs_old = !matches!(change, Change::Set(_));
        match self.local(name) {
            Some((Spot::Register(register), kind)) => {
                if let (Change::Step { up, .. }, false) = (change, keep)
                    && kind == Type::Name("int".into())
                {
                    self.code.op_with(if up { 0xC2 } else { 0xC3 }, &[register], 0);
                    return;
                }
                if needs_old {
                    self.code.load(register);
                }
                let old = self.new_value(change, keep);
                self.convert(&kind);
                if keep && old.is_none() {
                    self.code.op(0x2A, 1);
                }
                self.code.store(register);
                old.into_iter().for_each(|register| self.code.load(register));
            }
            Some((Spot::Slot(object, slot), kind)) => {
                self.code.load(object);
                if needs_old {
                    self.load_local(&Spot::Slot(object, slot));
                }
                let old = self.new_value(change, keep);
                self.convert(&kind);
                let kept = self.remember(old, keep);
                self.code.op_with(0x6D, &[slot], -2);
                kept.into_iter().for_each(|register| self.code.load(register));
            }
            None => {
                let id = self.name(name);
                self.code.op_with(if needs_old { 0x5D } else { 0x5E }, &[id], 1);
                if needs_old {
                    self.code.op(0x2A, 1);
                    self.code.op_with(0x66, &[id], 0);
                }
                let old = self.new_value(change, keep);
                let kept = self.remember(old, keep);
                let is_constant = self.in_constructor && self.scope.constants.contains(name);
                self.code.op_with(if is_new || is_constant { 0x68 } else { 0x61 }, &[id], -2);
                kept.into_iter().for_each(|register| self.code.load(register));
            }
        }
    }
}

/// True for `super.space::name`.
fn is_super(node: &Node) -> bool {
    matches!(&node.kind, Expr::Qualified(Some(object), ..) if matches!(object.kind, Expr::Super))
}
