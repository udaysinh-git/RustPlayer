//! AMF, the format Flash uses to turn objects into bytes: `writeObject`,
//! `readObject` and saved games. Version 3 and the older version 0.

use std::collections::HashMap;
use std::rc::Rc;

use super::{arg, key, text_arg, xml};
use crate::value::{Key, Obj, Str, Value};
use crate::vm::{Bytes, ClassId, Kind, NONE, Native, PUBLIC, Prop, PropName, Res, Throw, Vm};

/// Deepest nesting that is read or written.
const MAX_DEPTH: usize = 256;

fn too_deep(vm: &mut Vm) -> Throw {
    vm.error("Error", 1023, "Stack overflow occurred.")
}

/// Members of a class that are saved: public variables, and properties that
/// can be both read and set.
fn sealed(vm: &Vm, object: Obj) -> Vec<Str> {
    let mut found = Vec::new();
    for (name, list) in &vm.get(object).vt.props {
        for (ns, prop) in list {
            match prop {
                _ if *ns != PUBLIC => {}
                Prop::Slot(at, false) => found.push((0, *at, name.clone())),
                Prop::Access(get, set) if *get != NONE && *set != NONE => {
                    found.push((1, *get, name.clone()));
                }
                _ => {}
            }
        }
    }
    found.sort_by_key(|f| (f.0, f.1));
    found.into_iter().map(|f| f.2).collect()
}

fn entries(vm: &Vm, object: Obj) -> Vec<(Key, Value)> {
    let table = vm.get(object).table.as_ref();
    let all = table.into_iter().flat_map(|t| t.iter());
    all.filter(|e| e.enumerable).map(|e| (e.key.clone(), e.value.clone())).collect()
}

fn alias(vm: &Vm, class: ClassId) -> Str {
    let found = vm.aliases.iter().find(|a| a.1 == class);
    found.map_or_else(|| Str::new(""), |a| a.0.clone())
}

fn is_external(vm: &Vm, value: &Value) -> bool {
    vm.is_native(value, "IExternalizable")
}

fn new_bytes(vm: &mut Vm, data: Vec<u8>) -> Value {
    let bytes = Native::Bytes(Box::new(Bytes { data, ..Bytes::default() }));
    Value::Object(vm.alloc_with(vm.native_class("ByteArray"), bytes))
}

#[derive(Default)]
pub struct Writer {
    pub out: Vec<u8>,
    strings: HashMap<Str, u32>,
    objects: HashMap<Obj, u32>,
    traits: HashMap<ClassId, u32>,
    depth: usize,
}

impl Writer {
    fn number(&mut self, n: u32) {
        let n = n & 0x1FFF_FFFF;
        if n >= 0x20_0000 {
            self.out.push((n >> 22) as u8 | 0x80);
            self.out.push((n >> 15) as u8 | 0x80);
            self.out.push((n >> 8) as u8 | 0x80);
            self.out.push(n as u8);
            return;
        }
        for shift in [14, 7] {
            if n >> shift != 0 {
                self.out.push((n >> shift) as u8 | 0x80);
            }
        }
        self.out.push(n as u8 & 0x7F);
    }

    pub fn text(&mut self, text: &Str) {
        if text.is_empty() {
            return self.number(1);
        }
        if let Some(index) = self.strings.get(text).copied() {
            return self.number(index << 1);
        }
        self.strings.insert(text.clone(), self.strings.len() as u32);
        self.count(text.len());
        self.out.extend_from_slice(text.as_bytes());
    }

    fn count(&mut self, count: usize) {
        self.number(((count as u32) << 1) | 1);
    }

    fn is_known(&mut self, object: Obj) -> bool {
        if let Some(index) = self.objects.get(&object).copied() {
            self.number(index << 1);
            return true;
        }
        self.objects.insert(object, self.objects.len() as u32);
        false
    }

    pub fn value(&mut self, vm: &mut Vm, value: &Value) -> Res<()> {
        match value {
            Value::Undefined => self.out.push(0),
            Value::Null => self.out.push(1),
            Value::Bool(b) => self.out.push(2 + *b as u8),
            Value::Int(i) if (-0x1000_0000..0x1000_0000).contains(i) => {
                self.out.push(4);
                self.number(*i as u32);
            }
            Value::Uint(u) if *u < 0x1000_0000 => {
                self.out.push(4);
                self.number(*u);
            }
            Value::Int(_) | Value::Uint(_) | Value::Number(_) => {
                let n = vm.to_number(value)?;
                self.out.push(5);
                self.out.extend(n.to_be_bytes());
            }
            Value::Str(s) => {
                self.out.push(6);
                self.text(s);
            }
            Value::Object(o) => {
                if self.depth >= MAX_DEPTH {
                    return Err(too_deep(vm));
                }
                self.depth += 1;
                self.object(vm, *o, value)?;
                self.depth -= 1;
            }
        }
        Ok(())
    }

    fn start(&mut self, marker: u8, object: Obj) -> bool {
        self.out.push(marker);
        !self.is_known(object)
    }

    fn object(&mut self, vm: &mut Vm, o: Obj, value: &Value) -> Res<()> {
        if let Some(markup) = xml::to_markup(vm, value) {
            if self.start(0x0B, o) {
                self.count(markup.len());
                self.out.extend(markup.bytes());
            }
            return Ok(());
        }
        match &vm.get(o).native {
            Native::Function(..) | Native::Class(_) => self.out.push(0),
            Native::Date(time) => {
                let time = *time;
                if self.start(0x08, o) {
                    self.number(1);
                    self.out.extend(time.to_be_bytes());
                }
            }
            Native::Bytes(bytes) => {
                if self.start(0x0C, o) {
                    self.count(bytes.data.len());
                    self.out.extend_from_slice(&bytes.data);
                }
            }
            Native::Array(items) => {
                let items: Vec<Value> =
                    items.iter().map(|i| i.clone().unwrap_or_default()).collect();
                if self.start(0x09, o) {
                    self.count(items.len());
                    self.dynamic(vm, o)?;
                    for item in items {
                        self.value(vm, &item)?;
                    }
                }
            }
            Native::Vector(vector) => {
                let (items, fixed, kind) = (vector.items.clone(), vector.fixed, vector.kind);
                let marker = match kind {
                    Kind::Int => 0x0D,
                    Kind::Uint => 0x0E,
                    Kind::Number => 0x0F,
                    _ => 0x10,
                };
                if !self.start(marker, o) {
                    return Ok(());
                }
                self.count(items.len());
                self.out.push(fixed as u8);
                if marker == 0x10 {
                    let name = match kind {
                        Kind::Class(id) => alias(vm, id),
                        _ => Str::new(""),
                    };
                    self.text(&name);
                }
                for item in &items {
                    match marker {
                        0x0D | 0x0E => {
                            let n = vm.to_i32(item)?;
                            self.out.extend(n.to_be_bytes());
                        }
                        0x0F => {
                            let n = vm.to_number(item)?;
                            self.out.extend(n.to_be_bytes());
                        }
                        _ => self.value(vm, item)?,
                    }
                }
            }
            Native::Dictionary => {
                if self.start(0x11, o) {
                    let entries = entries(vm, o);
                    self.count(entries.len());
                    self.out.push(0);
                    for (key, item) in entries {
                        self.value(vm, &key.to_value())?;
                        self.value(vm, &item)?;
                    }
                }
            }
            _ => {
                if self.start(0x0A, o) {
                    self.members(vm, o, value)?;
                }
            }
        }
        Ok(())
    }

    fn members(&mut self, vm: &mut Vm, o: Obj, value: &Value) -> Res<()> {
        let class = vm.get(o).vt.class;
        let dynamic = vm.get(o).vt.dynamic;
        let external = is_external(vm, value);
        let names = if external { Vec::new() } else { sealed(vm, o) };
        if let Some(index) = self.traits.get(&class).copied() {
            self.number((index << 2) | 1);
        } else {
            self.traits.insert(class, self.traits.len() as u32);
            let name = alias(vm, class);
            if external {
                self.number(7);
                self.text(&name);
            } else {
                self.number(((names.len() as u32) << 4) | ((dynamic as u32) << 3) | 3);
                self.text(&name);
                names.iter().for_each(|n| self.text(n));
            }
        }
        if external {
            let target = new_bytes(vm, Vec::new());
            let name = PropName::public("writeExternal");
            vm.call_property(value, &name, std::slice::from_ref(&target))?;
            self.out.extend_from_slice(&super::bytes::own(vm, &target)?.data);
            return Ok(());
        }
        for name in names {
            let item = vm.get_property(value, &PropName::new(Rc::new([PUBLIC]), Key::Str(name)))?;
            self.value(vm, &item)?;
        }
        if dynamic {
            self.dynamic(vm, o)?;
        }
        Ok(())
    }

    fn dynamic(&mut self, vm: &mut Vm, o: Obj) -> Res<()> {
        for (key, item) in entries(vm, o) {
            let name = vm.to_str(&key.to_value())?;
            if !name.is_empty() {
                self.text(&name);
                self.value(vm, &item)?;
            }
        }
        self.number(1);
        Ok(())
    }

    // ----- Version 0 -----

    pub fn old_text(&mut self, text: &str) {
        let length = text.len().min(0xFFFF);
        self.out.extend((length as u16).to_be_bytes());
        self.out.extend_from_slice(&text.as_bytes()[..length]);
    }

    pub fn old_value(&mut self, vm: &mut Vm, value: &Value) -> Res<()> {
        match value {
            Value::Undefined => self.out.push(6),
            Value::Null => self.out.push(5),
            Value::Bool(b) => self.out.extend([1, *b as u8]),
            Value::Int(_) | Value::Uint(_) | Value::Number(_) => {
                let n = vm.to_number(value)?;
                self.out.push(0);
                self.out.extend(n.to_be_bytes());
            }
            Value::Str(s) if s.len() <= 0xFFFF => {
                self.out.push(2);
                self.old_text(s);
            }
            Value::Str(s) => {
                self.out.push(0x0C);
                self.out.extend((s.len() as u32).to_be_bytes());
                self.out.extend_from_slice(s.as_bytes());
            }
            Value::Object(o) => {
                if self.depth >= MAX_DEPTH {
                    return Err(too_deep(vm));
                }
                if let Some(index) = self.objects.get(o).filter(|i| **i <= 0xFFFF) {
                    self.out.push(7);
                    self.out.extend((*index as u16).to_be_bytes());
                    return Ok(());
                }
                self.depth += 1;
                self.old_object(vm, *o, value)?;
                self.depth -= 1;
            }
        }
        Ok(())
    }

    fn old_object(&mut self, vm: &mut Vm, o: Obj, value: &Value) -> Res<()> {
        if let Some(markup) = xml::to_markup(vm, value) {
            self.out.push(0x0F);
            self.out.extend((markup.len() as u32).to_be_bytes());
            self.out.extend(markup.bytes());
            return Ok(());
        }
        let mut names = Vec::new();
        match &vm.get(o).native {
            Native::Function(..) | Native::Class(_) => {
                self.out.push(6);
                return Ok(());
            }
            Native::Date(time) => {
                self.out.push(0x0B);
                self.out.extend(time.to_be_bytes());
                self.out.extend([0, 0]);
                return Ok(());
            }
            Native::Bytes(_) | Native::Vector(_) | Native::Dictionary => {
                let mut inner = Writer { depth: self.depth, ..Writer::default() };
                inner.value(vm, value)?;
                self.out.push(0x11);
                self.out.append(&mut inner.out);
                return Ok(());
            }
            Native::Array(items) => {
                let items: Vec<Value> =
                    items.iter().map(|i| i.clone().unwrap_or_default()).collect();
                self.objects.insert(o, self.objects.len() as u32);
                if entries(vm, o).is_empty() {
                    self.out.push(0x0A);
                    self.out.extend((items.len() as u32).to_be_bytes());
                    for item in &items {
                        self.old_value(vm, item)?;
                    }
                    return Ok(());
                }
                self.out.push(8);
                self.out.extend((items.len() as u32).to_be_bytes());
                for (index, item) in items.iter().enumerate() {
                    self.old_text(&index.to_string());
                    self.old_value(vm, item)?;
                }
            }
            _ => {
                self.objects.insert(o, self.objects.len() as u32);
                let name = alias(vm, vm.get(o).vt.class);
                if name.is_empty() {
                    self.out.push(3);
                } else {
                    self.out.push(0x10);
                    self.old_text(&name);
                }
                names = sealed(vm, o);
            }
        }
        for name in names {
            self.old_text(&name);
            let item = vm.get_property(value, &PropName::new(Rc::new([PUBLIC]), Key::Str(name)))?;
            self.old_value(vm, &item)?;
        }
        for (key, item) in entries(vm, o) {
            let name = vm.to_str(&key.to_value())?;
            self.old_text(&name);
            self.old_value(vm, &item)?;
        }
        self.out.extend([0, 0, 9]);
        Ok(())
    }
}

#[derive(Clone)]
struct Traits {
    class: Option<ClassId>,
    names: Vec<Str>,
    dynamic: bool,
    external: bool,
}

pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    strings: Vec<Str>,
    objects: Vec<Value>,
    traits: Vec<Traits>,
    depth: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        let (strings, objects, traits) = (Vec::new(), Vec::new(), Vec::new());
        Self { data, pos, strings, objects, traits, depth: 0 }
    }

    pub fn bytes(&mut self, vm: &mut Vm, count: usize) -> Res<&'a [u8]> {
        let found = self.pos.checked_add(count).and_then(|end| self.data.get(self.pos..end));
        match found {
            Some(found) => {
                self.pos += count;
                Ok(found)
            }
            None => Err(vm.error("EOFError", 2030, "End of file was encountered.")),
        }
    }

    fn array<const N: usize>(&mut self, vm: &mut Vm) -> Res<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.bytes(vm, N)?);
        Ok(out)
    }

    fn byte(&mut self, vm: &mut Vm) -> Res<u8> {
        Ok(self.array::<1>(vm)?[0])
    }

    fn double(&mut self, vm: &mut Vm) -> Res<f64> {
        Ok(f64::from_be_bytes(self.array(vm)?))
    }

    fn number(&mut self, vm: &mut Vm) -> Res<u32> {
        let mut value = 0;
        for _ in 0..3 {
            let byte = self.byte(vm)? as u32;
            value = (value << 7) | (byte & 0x7F);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Ok((value << 8) | self.byte(vm)? as u32)
    }

    pub fn text(&mut self, vm: &mut Vm) -> Res<Str> {
        let head = self.number(vm)?;
        if head & 1 == 0 {
            let found = self.strings.get(head as usize >> 1).cloned();
            return found.ok_or_else(|| broken(vm));
        }
        let bytes = self.bytes(vm, head as usize >> 1)?;
        let text = Str::from(String::from_utf8_lossy(bytes).into_owned());
        if !text.is_empty() {
            self.strings.push(text.clone());
        }
        Ok(text)
    }

    pub fn value(&mut self, vm: &mut Vm) -> Res<Value> {
        let marker = self.byte(vm)?;
        Ok(match marker {
            0 => Value::Undefined,
            1 => Value::Null,
            2 => Value::Bool(false),
            3 => Value::Bool(true),
            // The sign is in bit 28.
            4 => Value::Int((self.number(vm)? << 3) as i32 >> 3),
            5 => Value::Number(self.double(vm)?),
            6 => Value::Str(self.text(vm)?),
            7..=0x11 => {
                let head = self.number(vm)?;
                if head & 1 == 0 {
                    let found = self.objects.get(head as usize >> 1).cloned();
                    return found.ok_or_else(|| broken(vm));
                }
                if self.depth >= MAX_DEPTH {
                    return Err(too_deep(vm));
                }
                self.depth += 1;
                let value = self.object(vm, marker, head >> 1)?;
                self.depth -= 1;
                value
            }
            _ => return Err(broken(vm)),
        })
    }

    fn keep(&mut self, value: Value) -> Value {
        self.objects.push(value.clone());
        value
    }

    fn object(&mut self, vm: &mut Vm, marker: u8, head: u32) -> Res<Value> {
        let count = head as usize;
        // Every item takes at least one byte, so this cannot reserve too much.
        let left = self.data.len().saturating_sub(self.pos);
        if count > left && marker != 0x0A && marker != 0x08 {
            return Err(vm.error("EOFError", 2030, "End of file was encountered."));
        }
        match marker {
            0x08 => {
                let time = self.double(vm)?;
                let date = vm.alloc_with(vm.native_class("Date"), Native::Date(time));
                Ok(self.keep(Value::Object(date)))
            }
            0x09 => {
                let array = vm.new_array(Vec::new());
                self.keep(array.clone());
                loop {
                    let name = self.text(vm)?;
                    if name.is_empty() {
                        break;
                    }
                    let value = self.value(vm)?;
                    vm.set_property(&array, &PropName::public(&name), value)?;
                }
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push(Some(self.value(vm)?));
                }
                if let Value::Object(o) = &array
                    && let Native::Array(list) = &mut vm.get_mut(*o).native
                {
                    list.splice(0..items.len().min(list.len()), items);
                }
                Ok(array)
            }
            0x0A => self.instance(vm, head),
            0x07 | 0x0B => {
                let bytes = self.bytes(vm, count)?;
                let markup = String::from_utf8_lossy(bytes).into_owned();
                let value = xml::from_text(vm, markup)?;
                Ok(self.keep(value))
            }
            0x0C => {
                let data = self.bytes(vm, count)?.to_vec();
                let value = new_bytes(vm, data);
                Ok(self.keep(value))
            }
            0x0D..=0x10 => {
                let fixed = self.byte(vm)? != 0;
                let kind = match marker {
                    0x0D => Kind::Int,
                    0x0E => Kind::Uint,
                    0x0F => Kind::Number,
                    _ => {
                        let name = self.text(vm)?;
                        let class = vm.aliases.iter().find(|a| a.0 == name).map(|a| a.1);
                        class.map_or(Kind::Object, Kind::Class)
                    }
                };
                let vector = vm.new_vector(kind, Vec::new());
                self.keep(vector.clone());
                let mut items = Vec::new();
                for _ in 0..count {
                    let item = match marker {
                        0x0D => Value::Int(i32::from_be_bytes(self.array(vm)?)),
                        0x0E => Value::Uint(u32::from_be_bytes(self.array(vm)?)),
                        0x0F => Value::Number(self.double(vm)?),
                        _ => {
                            let item = self.value(vm)?;
                            vm.coerce_kind(item, kind)?
                        }
                    };
                    items.push(item);
                }
                if let Value::Object(o) = &vector
                    && let Native::Vector(list) = &mut vm.get_mut(*o).native
                {
                    (list.items, list.fixed) = (items, fixed);
                }
                Ok(vector)
            }
            _ => {
                self.byte(vm)?;
                let object = vm.alloc(vm.native_class("Dictionary"));
                self.keep(Value::Object(object));
                for _ in 0..count {
                    let name = match self.value(vm)? {
                        Value::Object(o) => Key::Object(o),
                        name => vm.to_key(&name)?,
                    };
                    let value = self.value(vm)?;
                    vm.get_mut(object).table_mut().set(name, value);
                }
                Ok(Value::Object(object))
            }
        }
    }

    fn instance(&mut self, vm: &mut Vm, head: u32) -> Res<Value> {
        let traits = if head & 1 == 0 {
            let found = self.traits.get(head as usize >> 1).cloned();
            found.ok_or_else(|| broken(vm))?
        } else {
            let name = self.text(vm)?;
            let class = vm.aliases.iter().find(|a| a.0 == name && !name.is_empty()).map(|a| a.1);
            let mut names = Vec::new();
            for _ in 0..head >> 3 {
                names.push(self.text(vm)?);
            }
            let (external, dynamic) = (head & 2 != 0, head & 4 != 0);
            let traits = Traits { class, names, dynamic, external };
            self.traits.push(traits.clone());
            traits
        };
        let object = match traits.class {
            Some(class) => vm.construct(class, &[])?,
            None => Value::Object(vm.new_object()),
        };
        self.keep(object.clone());
        if traits.external {
            if !is_external(vm, &object) {
                return Err(broken(vm));
            }
            let source = new_bytes(vm, self.data[self.pos..].to_vec());
            let name = PropName::public("readExternal");
            vm.call_property(&object, &name, std::slice::from_ref(&source))?;
            self.pos = (self.pos + super::bytes::own(vm, &source)?.pos).min(self.data.len());
            return Ok(object);
        }
        for name in &traits.names {
            let value = self.value(vm)?;
            put(vm, &object, name, value)?;
        }
        if !traits.dynamic {
            return Ok(object);
        }
        loop {
            let name = self.text(vm)?;
            if name.is_empty() {
                return Ok(object);
            }
            let value = self.value(vm)?;
            put(vm, &object, &name, value)?;
        }
    }

    // ----- Version 0 -----

    pub fn old_text(&mut self, vm: &mut Vm) -> Res<Str> {
        let length = u16::from_be_bytes(self.array(vm)?) as usize;
        self.plain(vm, length)
    }

    fn long_text(&mut self, vm: &mut Vm) -> Res<Str> {
        let length = u32::from_be_bytes(self.array(vm)?) as usize;
        self.plain(vm, length)
    }

    fn plain(&mut self, vm: &mut Vm, length: usize) -> Res<Str> {
        Ok(Str::from(String::from_utf8_lossy(self.bytes(vm, length)?).into_owned()))
    }

    pub fn old_value(&mut self, vm: &mut Vm) -> Res<Value> {
        if self.depth >= MAX_DEPTH {
            return Err(too_deep(vm));
        }
        self.depth += 1;
        let value = match self.byte(vm)? {
            0 => Value::Number(self.double(vm)?),
            1 => Value::Bool(self.byte(vm)? != 0),
            2 => Value::Str(self.old_text(vm)?),
            3 => {
                let object = Value::Object(vm.new_object());
                self.old_members(vm, object)?
            }
            5 => Value::Null,
            6 | 0x0D => Value::Undefined,
            7 => {
                let index = u16::from_be_bytes(self.array(vm)?) as usize;
                match self.objects.get(index) {
                    Some(found) => found.clone(),
                    None => return Err(broken(vm)),
                }
            }
            8 => {
                self.bytes(vm, 4)?;
                let array = vm.new_array(Vec::new());
                self.old_members(vm, array)?
            }
            0x0A => {
                let count = u32::from_be_bytes(self.array(vm)?);
                let array = vm.new_array(Vec::new());
                self.keep(array.clone());
                for index in 0..count {
                    let item = self.old_value(vm)?;
                    let name = PropName::new(Rc::new([PUBLIC]), Key::Index(index));
                    vm.set_property(&array, &name, item)?;
                }
                array
            }
            0x0B => {
                let time = self.double(vm)?;
                self.bytes(vm, 2)?;
                Value::Object(vm.alloc_with(vm.native_class("Date"), Native::Date(time)))
            }
            0x0C => Value::Str(self.long_text(vm)?),
            0x0F => {
                let markup = self.long_text(vm)?;
                xml::from_text(vm, markup.to_string())?
            }
            0x10 => {
                let name = self.old_text(vm)?;
                let class = vm.aliases.iter().find(|a| a.0 == name).map(|a| a.1);
                let object = match class {
                    Some(class) => vm.construct(class, &[])?,
                    None => Value::Object(vm.new_object()),
                };
                self.old_members(vm, object)?
            }
            0x11 => {
                let mut inner = Reader::new(self.data, self.pos);
                inner.depth = self.depth;
                let value = inner.value(vm)?;
                self.pos = inner.pos;
                value
            }
            _ => return Err(broken(vm)),
        };
        self.depth -= 1;
        Ok(value)
    }

    fn old_members(&mut self, vm: &mut Vm, object: Value) -> Res<Value> {
        self.keep(object.clone());
        loop {
            let name = self.old_text(vm)?;
            if name.is_empty() && self.data.get(self.pos) == Some(&9) {
                self.pos += 1;
                return Ok(object);
            }
            let value = self.old_value(vm)?;
            put(vm, &object, &name, value)?;
        }
    }
}

fn broken(vm: &mut Vm) -> Throw {
    vm.error("RangeError", 2006, "The supplied index is out of bounds.")
}

/// Sets what was read. Members that the class no longer has are left out.
fn put(vm: &mut Vm, object: &Value, name: &str, value: Value) -> Res<()> {
    match vm.set_property(object, &PropName::public(name), value) {
        Err(Throw::Value(_)) | Ok(()) => Ok(()),
        fatal => fatal,
    }
}

pub fn write_object(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut writer = Writer::default();
    if super::bytes::own(vm, this)?.old_objects {
        writer.old_value(vm, &arg(args, 0))?;
    } else {
        writer.value(vm, &arg(args, 0))?;
    }
    super::bytes::put(vm, this, &writer.out)
}

pub fn read_object(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let bytes = super::bytes::own(vm, this)?;
    let (old, pos) = (bytes.old_objects, bytes.pos);
    let data = bytes.data.get(pos..).unwrap_or_default().to_vec();
    let mut reader = Reader::new(&data, 0);
    let value = if old { reader.old_value(vm) } else { reader.value(vm) };
    let used = reader.pos;
    super::bytes::own(vm, this)?.pos = pos + used;
    value
}

/// Contents of a saved game file, in the same format as Flash Player's .sol.
pub fn save(vm: &mut Vm, name: &str, data: Obj, old: bool) -> Res<Vec<u8>> {
    let mut writer = Writer::default();
    for (key, value) in entries(vm, data) {
        let name = vm.to_str(&key.to_value())?;
        if matches!(value.object().map(|o| &vm.get(o).native), Some(Native::Function(..))) {
            continue;
        }
        if old {
            writer.old_text(&name);
            writer.old_value(vm, &value)?;
        } else {
            writer.text(&name);
            writer.value(vm, &value)?;
        }
        writer.out.push(0);
    }
    let mut body = Writer::default();
    body.out.extend(b"TCSO\0\x04\0\0\0\0");
    body.old_text(name);
    body.out.extend([0, 0, 0, if old { 0 } else { 3 }]);
    body.out.append(&mut writer.out);
    let mut file = vec![0, 0xBF];
    file.extend((body.out.len() as u32).to_be_bytes());
    file.append(&mut body.out);
    Ok(file)
}

/// Reads a saved game into an object. Stops at the first broken part.
pub fn restore(vm: &mut Vm, file: &[u8]) -> Res<Obj> {
    let data = vm.new_object();
    if file.get(..2) != Some(&[0, 0xBF][..]) || file.get(6..10) != Some(&b"TCSO"[..]) {
        return Ok(data);
    }
    let mut reader = Reader::new(file, 16);
    let result = restore_into(vm, &mut reader, data);
    match result {
        Err(Throw::Fatal(message)) => Err(Throw::Fatal(message)),
        _ => Ok(data),
    }
}

fn restore_into(vm: &mut Vm, reader: &mut Reader, data: Obj) -> Res<()> {
    reader.old_text(vm)?;
    let old = reader.array::<4>(vm)?[3] == 0;
    while reader.pos < reader.data.len() {
        let name = if old { reader.old_text(vm)? } else { reader.text(vm)? };
        let value = if old { reader.old_value(vm)? } else { reader.value(vm)? };
        reader.byte(vm)?;
        vm.get_mut(data).table_mut().set(key(&name), value);
    }
    Ok(())
}

pub fn register_alias(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let name = text_arg(vm, args, 0)?;
    let Some(class) = vm.class_id(&arg(args, 1)) else {
        return Err(vm.type_error(2007, "Parameter classObject must be non-null."));
    };
    vm.aliases.retain(|a| a.0 != name && a.1 != class);
    vm.aliases.push((name, class));
    Ok(Value::Undefined)
}

pub fn class_by_alias(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let name = text_arg(vm, args, 0)?;
    match vm.aliases.iter().find(|a| a.0 == name) {
        Some((_, class)) => Ok(Value::Object(vm.class(*class).object)),
        None => {
            let message = format!("Class {} could not be found.", &*name);
            Err(vm.error("ReferenceError", 1014, &message))
        }
    }
}
