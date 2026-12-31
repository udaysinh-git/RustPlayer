//! Writes ABC files.

use std::collections::HashMap;

/// A list of constants without duplicates. Number 0 has a fixed meaning.
#[derive(Default)]
pub struct Pool {
    known: HashMap<Vec<u8>, u32>,
    data: Vec<u8>,
}

impl Pool {
    fn add(&mut self, bytes: Vec<u8>) -> u32 {
        let next = self.known.len() as u32 + 1;
        if let Some(known) = self.known.get(&bytes) {
            return *known;
        }
        self.data.extend(&bytes);
        self.known.insert(bytes, next);
        next
    }

    fn write(&self, out: &mut Vec<u8>) {
        number(out, if self.known.is_empty() { 0 } else { self.known.len() as u32 + 1 });
        out.extend(&self.data);
    }
}

/// Variable length, 7 bits in each byte.
pub fn number(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub const PUBLIC: u8 = 0x16;
pub const INTERNAL: u8 = 0x17;
pub const PROTECTED: u8 = 0x18;
pub const STATIC_PROTECTED: u8 = 0x1A;
pub const PRIVATE: u8 = 0x05;
pub const NAMESPACE: u8 = 0x08;

/// A constant that a file can store: its kind and number.
pub type Constant = (u8, u32);

pub struct Trait {
    pub name: u32,
    pub is_final: bool,
    pub is_override: bool,
    pub kind: TraitKind,
}

pub enum TraitKind {
    /// A `value` of 0 stands for the default of the type.
    Slot { id: u32, type_name: u32, constant: bool, value: Constant },
    Method(u32),
    Getter(u32),
    Setter(u32),
    Class(u32),
}

pub struct Method {
    pub name: u32,
    pub parameters: Vec<u32>,
    pub result: u32,
    pub defaults: Vec<Constant>,
    pub flags: u8,
    pub body: Option<Body>,
}

pub struct Body {
    pub stack: u32,
    pub locals: u32,
    pub scopes: u32,
    pub code: Vec<u8>,
    pub exceptions: Vec<Exception>,
    pub traits: Vec<Trait>,
}

#[derive(Clone, Copy)]
pub struct Exception {
    pub from: u32,
    pub to: u32,
    pub target: u32,
    pub type_name: u32,
    pub variable: u32,
}

pub struct Class {
    pub name: u32,
    pub base: u32,
    pub flags: u8,
    pub protected: u32,
    pub interfaces: Vec<u32>,
    pub constructor: u32,
    pub traits: Vec<Trait>,
    pub class_constructor: u32,
    pub class_traits: Vec<Trait>,
}

pub struct Script {
    pub method: u32,
    pub traits: Vec<Trait>,
}

#[derive(Default)]
pub struct Abc {
    ints: Pool,
    uints: Pool,
    doubles: Pool,
    strings: Pool,
    namespaces: Pool,
    sets: Pool,
    names: Pool,
    pub methods: Vec<Method>,
    pub classes: Vec<Class>,
    pub scripts: Vec<Script>,
}

impl Abc {
    pub fn int(&mut self, value: i32) -> u32 {
        let mut bytes = Vec::new();
        number(&mut bytes, value as u32);
        self.ints.add(bytes)
    }

    pub fn uint(&mut self, value: u32) -> u32 {
        let mut bytes = Vec::new();
        number(&mut bytes, value);
        self.uints.add(bytes)
    }

    pub fn double(&mut self, value: f64) -> u32 {
        self.doubles.add(value.to_le_bytes().into())
    }

    pub fn string(&mut self, value: &str) -> u32 {
        let mut bytes = Vec::new();
        number(&mut bytes, value.len() as u32);
        bytes.extend(value.as_bytes());
        self.strings.add(bytes)
    }

    pub fn namespace(&mut self, kind: u8, name: &str) -> u32 {
        let mut bytes = vec![kind];
        number(&mut bytes, self.string(name));
        self.namespaces.add(bytes)
    }

    pub fn set(&mut self, namespaces: &[u32]) -> u32 {
        let mut bytes = Vec::new();
        number(&mut bytes, namespaces.len() as u32);
        namespaces.iter().for_each(|n| number(&mut bytes, *n));
        self.sets.add(bytes)
    }

    /// A name in one namespace.
    pub fn name(&mut self, namespace: u32, name: &str) -> u32 {
        let mut bytes = vec![0x07];
        number(&mut bytes, namespace);
        number(&mut bytes, self.string(name));
        self.names.add(bytes)
    }

    /// A name in any namespace of a set.
    pub fn name_in(&mut self, set: u32, name: &str) -> u32 {
        let mut bytes = vec![0x09];
        number(&mut bytes, self.string(name));
        number(&mut bytes, set);
        self.names.add(bytes)
    }

    /// A name that comes from the stack.
    pub fn late_name(&mut self, set: u32) -> u32 {
        let mut bytes = vec![0x1B];
        number(&mut bytes, set);
        self.names.add(bytes)
    }

    /// A name whose namespace comes from the stack.
    pub fn open_name(&mut self, name: &str) -> u32 {
        let mut bytes = vec![0x0F];
        number(&mut bytes, self.string(name));
        self.names.add(bytes)
    }

    /// Both the namespace and the name come from the stack.
    pub fn late_open_name(&mut self) -> u32 {
        self.names.add(vec![0x11])
    }

    /// Such as `Vector.<int>`.
    pub fn generic(&mut self, base: u32, parameter: u32) -> u32 {
        let mut bytes = vec![0x1D];
        number(&mut bytes, base);
        number(&mut bytes, 1);
        number(&mut bytes, parameter);
        self.names.add(bytes)
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = vec![16, 0, 46, 0];
        let pools =
            [&self.ints, &self.uints, &self.doubles, &self.strings, &self.namespaces, &self.sets, &self.names];
        pools.into_iter().for_each(|p| p.write(&mut out));
        let o = &mut out;
        number(o, self.methods.len() as u32);
        for method in &self.methods {
            number(o, method.parameters.len() as u32);
            number(o, method.result);
            method.parameters.iter().for_each(|p| number(o, *p));
            number(o, method.name);
            let has_defaults = !method.defaults.is_empty();
            o.push(method.flags | if has_defaults { 8 } else { 0 });
            if has_defaults {
                number(o, method.defaults.len() as u32);
                for (kind, index) in &method.defaults {
                    number(o, *index);
                    o.push(*kind);
                }
            }
        }
        number(o, 0); // Metadata.
        number(o, self.classes.len() as u32);
        for class in &self.classes {
            number(o, class.name);
            number(o, class.base);
            o.push(class.flags);
            if class.flags & 8 != 0 {
                number(o, class.protected);
            }
            number(o, class.interfaces.len() as u32);
            class.interfaces.iter().for_each(|i| number(o, *i));
            number(o, class.constructor);
            traits(o, &class.traits);
        }
        for class in &self.classes {
            number(o, class.class_constructor);
            traits(o, &class.class_traits);
        }
        number(o, self.scripts.len() as u32);
        for script in &self.scripts {
            number(o, script.method);
            traits(o, &script.traits);
        }
        number(o, self.methods.iter().filter(|m| m.body.is_some()).count() as u32);
        for (index, method) in self.methods.iter().enumerate() {
            let Some(body) = &method.body else { continue };
            number(o, index as u32);
            number(o, body.stack);
            number(o, body.locals);
            number(o, 0);
            number(o, body.scopes);
            number(o, body.code.len() as u32);
            o.extend(&body.code);
            number(o, body.exceptions.len() as u32);
            for e in &body.exceptions {
                [e.from, e.to, e.target, e.type_name, e.variable].into_iter().for_each(|n| number(o, n));
            }
            traits(o, &body.traits);
        }
        out
    }
}

fn traits(out: &mut Vec<u8>, list: &[Trait]) {
    number(out, list.len() as u32);
    for item in list {
        number(out, item.name);
        let flags = (item.is_final as u8) << 4 | (item.is_override as u8) << 5;
        let (kind, id, value) = match item.kind {
            TraitKind::Slot { id, type_name, constant, .. } => (if constant { 6 } else { 0 }, id, type_name),
            TraitKind::Method(method) => (1, 0, method),
            TraitKind::Getter(method) => (2, 0, method),
            TraitKind::Setter(method) => (3, 0, method),
            TraitKind::Class(class) => (4, 0, class),
        };
        out.push(kind | flags);
        number(out, id);
        number(out, value);
        if let TraitKind::Slot { value: (kind, index), .. } = item.kind {
            number(out, index);
            if index != 0 {
                out.push(kind);
            }
        }
    }
}
