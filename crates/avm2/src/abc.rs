//! Reads ActionScript 3 bytecode (ABC) files.

use std::collections::HashMap;

use rp_core::{Error, Result};

use crate::value::Str;

pub struct Abc {
    pub ints: Vec<i32>,
    pub uints: Vec<u32>,
    pub doubles: Vec<f64>,
    pub strings: Vec<Str>,
    /// Namespace kind, then string index.
    pub namespaces: Vec<(u8, u32)>,
    pub namespace_sets: Vec<Vec<u32>>,
    pub multinames: Vec<Multiname>,
    pub methods: Vec<Method>,
    pub instances: Vec<Instance>,
    pub classes: Vec<Init>,
    pub scripts: Vec<Init>,
    pub bodies: HashMap<u32, Body>,
}

#[derive(Debug, Clone)]
pub struct Multiname {
    pub namespaces: Namespaces,
    /// String index. `None` when the name comes from the stack.
    pub name: Option<u32>,
    pub attribute: bool,
    /// For `Vector.<T>`: the generic class and its type argument.
    pub generic: Option<(u32, u32)>,
}

#[derive(Debug, Clone)]
pub enum Namespaces {
    One(u32),
    Set(u32),
    FromStack,
}

pub struct Method {
    pub name: u32,
    pub return_type: u32,
    pub params: Vec<u32>,
    /// Kind and constant index of default values for the last parameters.
    pub optional: Vec<(u8, u32)>,
    pub flags: u8,
}

impl Method {
    pub fn needs_arguments(&self) -> bool {
        self.flags & 0x01 != 0
    }
    pub fn needs_rest(&self) -> bool {
        self.flags & 0x04 != 0
    }
}

pub struct Instance {
    pub name: u32,
    pub super_name: u32,
    pub flags: u8,
    pub protected: Option<u32>,
    pub interfaces: Vec<u32>,
    pub init: u32,
    pub traits: Vec<Trait>,
}

impl Instance {
    pub fn is_sealed(&self) -> bool {
        self.flags & 1 != 0
    }
    pub fn is_final(&self) -> bool {
        self.flags & 2 != 0
    }
    pub fn is_interface(&self) -> bool {
        self.flags & 4 != 0
    }
}

/// A class or script initialiser with its members.
pub struct Init {
    pub method: u32,
    pub traits: Vec<Trait>,
}

#[derive(Debug, Clone)]
pub struct Trait {
    pub name: u32,
    pub kind: TraitKind,
    /// Metadata indexes are not kept.
    pub is_override: bool,
}

#[derive(Debug, Clone)]
pub enum TraitKind {
    Slot { id: u32, type_name: u32, value: Option<(u8, u32)>, constant: bool },
    Method { method: u32 },
    Getter { method: u32 },
    Setter { method: u32 },
    Class { id: u32, class: u32 },
    Function { id: u32, method: u32 },
}

pub struct Body {
    pub locals: u32,
    pub code: Vec<u8>,
    pub exceptions: Vec<Exception>,
    pub traits: Vec<Trait>,
}

#[derive(Debug, Clone)]
pub struct Exception {
    pub from: u32,
    pub to: u32,
    pub target: u32,
    pub type_name: u32,
    pub variable: u32,
}

pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl Reader<'_> {
    pub fn u8(&mut self) -> Result<u8> {
        let byte = self.data.get(self.pos).copied();
        self.pos += 1;
        byte.ok_or_else(|| Error::new("the script ends too early"))
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    pub fn s24(&mut self) -> Result<i32> {
        let bytes = [0, self.u8()?, self.u8()?, self.u8()?];
        Ok(i32::from_le_bytes(bytes) >> 8)
    }

    /// Variable length integer of up to 32 bits.
    pub fn u30(&mut self) -> Result<u32> {
        let mut value = 0u32;
        for shift in [0, 7, 14, 21, 28] {
            let byte = self.u8()?;
            value |= ((byte & 0x7F) as u32) << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        Ok(value)
    }

    fn bytes(&mut self, count: usize) -> Result<&[u8]> {
        let end = self.pos.checked_add(count);
        let slice = end.and_then(|end| self.data.get(self.pos..end));
        self.pos = self.pos.saturating_add(count);
        slice.ok_or_else(|| Error::new("the script ends too early"))
    }

    /// Reads a counted list. Pools leave out entry 0, which `first` fills in.
    fn pool<T>(&mut self, first: T, mut read: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.u30()?;
        let mut out = vec![first];
        for _ in 1..count {
            out.push(read(self)?);
        }
        Ok(out)
    }

    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.u30()?;
        let mut out = Vec::new();
        for _ in 0..count {
            out.push(read(self)?);
        }
        Ok(out)
    }

    fn traits(&mut self) -> Result<Vec<Trait>> {
        self.list(|r| {
            let name = r.u30()?;
            let tag = r.u8()?;
            let id = r.u30()?;
            let kind = match tag & 0xF {
                kind @ (0 | 6) => {
                    let type_name = r.u30()?;
                    let index = r.u30()?;
                    let value = if index == 0 { None } else { Some((r.u8()?, index)) };
                    TraitKind::Slot { id, type_name, value, constant: kind == 6 }
                }
                1 => TraitKind::Method { method: r.u30()? },
                2 => TraitKind::Getter { method: r.u30()? },
                3 => TraitKind::Setter { method: r.u30()? },
                4 => TraitKind::Class { id, class: r.u30()? },
                5 => TraitKind::Function { id, method: r.u30()? },
                kind => return Err(Error::new(format!("unknown trait kind {kind}"))),
            };
            if tag & 0x40 != 0 {
                r.list(|r| r.u30())?;
            }
            Ok(Trait { name, kind, is_override: tag & 0x20 != 0 })
        })
    }
}

pub fn parse(data: &[u8]) -> Result<Abc> {
    let mut r = Reader { data, pos: 0 };
    let r = &mut r;
    r.u16()?;
    r.u16()?;
    let ints = r.pool(0, |r| Ok(r.u30()? as i32))?;
    let uints = r.pool(0, |r| r.u30())?;
    let doubles = r.pool(f64::NAN, |r| {
        let mut raw = [0; 8];
        raw.copy_from_slice(r.bytes(8)?);
        Ok(f64::from_le_bytes(raw))
    })?;
    let strings = r.pool(Str::new(""), |r| {
        let length = r.u30()? as usize;
        Ok(Str::from(String::from_utf8_lossy(r.bytes(length)?).into_owned()))
    })?;
    let namespaces = r.pool((0, 0), |r| Ok((r.u8()?, r.u30()?)))?;
    let namespace_sets = r.pool(Vec::new(), |r| r.list(|r| r.u30()))?;
    let any =
        Multiname { namespaces: Namespaces::One(0), name: Some(0), attribute: false, generic: None };
    let multinames = r.pool(any, |r| {
        let kind = r.u8()?;
        let mut generic = None;
        let (namespaces, name) = match kind {
            0x07 | 0x0D => (Namespaces::One(r.u30()?), Some(r.u30()?)),
            0x0F | 0x10 => (Namespaces::FromStack, Some(r.u30()?)),
            0x11 | 0x12 => (Namespaces::FromStack, None),
            0x09 | 0x0E => {
                let name = r.u30()?;
                (Namespaces::Set(r.u30()?), Some(name))
            }
            0x1B | 0x1C => (Namespaces::Set(r.u30()?), None),
            0x1D => {
                let base = r.u30()?;
                let params = r.list(|r| r.u30())?;
                generic = Some((base, params.first().copied().unwrap_or(0)));
                (Namespaces::One(0), Some(0))
            }
            _ => return Err(Error::new(format!("unknown name kind {kind:#04x}"))),
        };
        let attribute = matches!(kind, 0x0D | 0x10 | 0x12 | 0x0E | 0x1C);
        Ok(Multiname { namespaces, name, attribute, generic })
    })?;

    let methods = r.list(|r| {
        let count = r.u30()?;
        let return_type = r.u30()?;
        let mut params = Vec::new();
        for _ in 0..count {
            params.push(r.u30()?);
        }
        let name = r.u30()?;
        let flags = r.u8()?;
        let mut optional = Vec::new();
        if flags & 0x08 != 0 {
            optional = r.list(|r| {
                let index = r.u30()?;
                Ok((r.u8()?, index))
            })?;
        }
        if flags & 0x80 != 0 {
            for _ in 0..count {
                r.u30()?;
            }
        }
        Ok(Method { name, return_type, params, optional, flags })
    })?;
    r.list(|r| {
        r.u30()?;
        let items = r.u30()?;
        for _ in 0..items {
            r.u30()?;
            r.u30()?;
        }
        Ok(())
    })?;

    let class_count = r.u30()?;
    let mut instances = Vec::new();
    for _ in 0..class_count {
        let name = r.u30()?;
        let super_name = r.u30()?;
        let flags = r.u8()?;
        let protected = if flags & 8 != 0 { Some(r.u30()?) } else { None };
        let interfaces = r.list(|r| r.u30())?;
        let init = r.u30()?;
        let traits = r.traits()?;
        instances.push(Instance { name, super_name, flags, protected, interfaces, init, traits });
    }
    let mut classes = Vec::new();
    for _ in 0..class_count {
        classes.push(Init { method: r.u30()?, traits: r.traits()? });
    }
    let scripts = r.list(|r| Ok(Init { method: r.u30()?, traits: r.traits()? }))?;
    let mut bodies = HashMap::new();
    for _ in 0..r.u30()? {
        let method = r.u30()?;
        r.u30()?; // Stack size. Our stack grows as needed.
        let locals = r.u30()?;
        r.u30()?;
        r.u30()?;
        let length = r.u30()? as usize;
        let code = r.bytes(length)?.to_vec();
        let exceptions = r.list(|r| {
            Ok(Exception {
                from: r.u30()?,
                to: r.u30()?,
                target: r.u30()?,
                type_name: r.u30()?,
                variable: r.u30()?,
            })
        })?;
        let traits = r.traits()?;
        if locals > 0xFFFF {
            return Err(Error::new("a script function has too many variables"));
        }
        bodies.insert(method, Body { locals, code, exceptions, traits });
    }
    Ok(Abc {
        ints,
        uints,
        doubles,
        strings,
        namespaces,
        namespace_sets,
        multinames,
        methods,
        instances,
        classes,
        scripts,
        bodies,
    })
}
