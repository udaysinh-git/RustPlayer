//! Decodes and runs bytecode.

use std::cmp::Ordering;
use std::rc::Rc;
use std::time::Instant;

use crate::abc::Exception;
use crate::builtins::xml;
use crate::lower::{Decoded, Known, NOWHERE, Op, Raw, Reg, Site, decode};
use crate::value::{Key, Obj, Str, Value, wrap_i32};
use crate::vm::{
    Code, Func, Kind, NONE, Native, PUBLIC, Prop, PropName, Res, Scope, Throw, Unit, Vm, pool,
};

impl Decoded {
    fn line(&self, offset: u32) -> Option<u32> {
        let next = self.lines.partition_point(|(at, _)| *at <= offset);
        next.checked_sub(1).map(|at| self.lines[at].1)
    }
}

/// Where a scope chain had a name.
pub struct Found {
    /// Nothing was added to any table since.
    tables: u32,
    saved: Rc<Vec<Scope>>,
    /// Tables of the scopes that the function itself opened.
    local: [u32; MAX_LOCAL],
    count: usize,
    place: Place,
}

/// Longest list of a function's own scopes to remember.
const MAX_LOCAL: usize = 4;

#[derive(Clone, Copy)]
enum Place {
    Saved(usize),
    Local(usize),
    Global(Obj),
}

struct Frame<'a> {
    unit: &'a Rc<Unit>,
    func: &'a Func,
    method: u32,
    /// The variables, then the stack.
    regs: Vec<Value>,
    /// Where the stack ends, while `Vm::plain` runs.
    sp: usize,
    scopes: Vec<Scope>,
    pc: usize,
    /// Default XML namespace to go back to, if this function changed it.
    outer_space: Option<Str>,
}

impl Frame<'_> {
    #[inline(always)]
    fn at(&self, reg: Reg) -> &Value {
        &self.regs[reg as usize]
    }

    #[inline(always)]
    fn set(&mut self, reg: Reg, value: Value) {
        self.regs[reg as usize] = value;
    }

    /// Like `set`, for results that may not be wanted.
    fn put(&mut self, reg: Reg, value: Value) {
        if reg != NOWHERE {
            self.set(reg, value);
        }
    }

    fn list(&self, from: Reg, count: u16) -> &[Value] {
        &self.regs[from as usize..from as usize + count as usize]
    }

    fn pop(&mut self) -> Value {
        self.sp -= 1;
        std::mem::take(&mut self.regs[self.sp])
    }

    fn push(&mut self, value: impl Into<Value>) {
        self.regs[self.sp] = value.into();
        self.sp += 1;
    }

    fn top(&self) -> Value {
        self.regs[self.sp - 1].clone()
    }

    fn pop_many(&mut self, count: u32) -> Vec<Value> {
        let end = self.sp;
        self.sp -= count as usize;
        self.regs[self.sp..end].iter_mut().map(std::mem::take).collect()
    }

    fn global(&self) -> Value {
        let first = self.func.scope.first().or_else(|| self.scopes.first());
        first.map(|s| s.value.clone()).unwrap_or_default()
    }
}

impl Vm {
    pub fn run(
        &mut self,
        unit: &Rc<Unit>,
        method: u32,
        func: &Rc<Func>,
        this: &Value,
        args: &[Value],
    ) -> Res<Value> {
        let kept = pool(&unit.code, method)?;
        let code = match kept.get() {
            Some(code) => code,
            None => {
                let code = Box::new(decode(unit, method).map_err(Throw::Fatal)?);
                kept.get_or_init(|| code)
            }
        };
        let info = pool(&unit.abc.methods, method)?;
        let mut regs = self.spare_values.pop().unwrap_or_default();
        let this = match this {
            Value::Undefined | Value::Null => {
                func.scope.first().map(|s| s.value.clone()).unwrap_or(Value::Null)
            }
            _ => this.clone(),
        };
        regs.push(this);

        let count = info.params.len();
        let required = count.saturating_sub(info.optional.len());
        let open_ended = info.needs_rest() || info.needs_arguments();
        let untyped = info.params.iter().all(|p| *p == 0);
        let too_few = args.len() < required && (func.is_method || !untyped);
        if too_few || (args.len() > count && !open_ended && func.is_method) {
            let class = func.class.map(|c| self.qualified_name(c));
            let name = match class {
                Some(class) => {
                    let short = class.rsplit("::").next().unwrap_or_default();
                    if *short == *func.name { format!("{class}()") } else { format!("{class}/{}()", &*func.name) }
                }
                None => format!("{}()", &*func.name),
            };
            let given = args.len();
            let message =
                format!("Argument count mismatch on {name}. Expected {required}, got {given}.");
            return Err(self.error("ArgumentError", 1063, &message));
        }
        for (index, type_name) in info.params.iter().enumerate() {
            let value = match args.get(index) {
                Some(value) => value.clone(),
                None if index >= required => {
                    let (kind, constant) = info.optional[index - required];
                    if constant == 0 { Value::Undefined } else { self.constant(unit, kind, constant)? }
                }
                None => Value::Undefined,
            };
            regs.push(if *type_name == 0 { value } else { self.coerce(value, unit, *type_name)? });
        }
        if info.needs_rest() {
            let rest = args.get(count..).unwrap_or_default().to_vec();
            regs.push(self.new_array(rest));
        } else if info.needs_arguments() {
            let arguments = self.new_array(args.to_vec());
            if let Value::Object(o) = &arguments {
                let callee = self.new_function(func.clone(), None);
                self.get_mut(*o).table_mut().set_hidden(Key::Str(Str::new("callee")), callee);
            }
            regs.push(arguments);
        }
        regs.resize(code.size, Value::Undefined);

        let mut frame = Frame {
            unit,
            func,
            method,
            regs,
            sp: 0,
            scopes: self.spare_scopes.pop().unwrap_or_default(),
            pc: 0,
            outer_space: None,
        };
        let depth = self.depth;
        let result = loop {
            match self.execute(&mut frame, code) {
                Ok(value) if info.return_type == 0 => break Ok(value),
                Ok(value) => break self.coerce(value, unit, info.return_type),
                Err(Throw::Value(error)) => {
                    self.depth = depth;
                    let offset = code.offsets[frame.pc - 1];
                    let mut target = None;
                    for exception in &code.exceptions {
                        if offset < exception.from || offset >= exception.to {
                            continue;
                        }
                        let matches = match self.resolve_kind(unit, exception.type_name)? {
                            Kind::Any => true,
                            Kind::Object => exception_is_object(unit, exception) && !error.is_nothing(),
                            kind => self.matches(&error, kind),
                        };
                        if matches {
                            target = Some(exception.target);
                            break;
                        }
                    }
                    let Some(target) = target else {
                        self.trace_error(&error, func, unit, code, offset);
                        break Err(Throw::Value(error));
                    };
                    self.trace.clear();
                    frame.pc = target as usize;
                    frame.scopes.clear();
                    frame.regs[code.locals] = error;
                }
                Err(fatal) => break Err(fatal),
            }
        };
        if let Some(space) = frame.outer_space.take() {
            self.xml.default_space = space;
        }
        // Keep the memory for the next call.
        if self.spare_scopes.len() < 64 {
            let Frame { mut regs, mut scopes, .. } = frame;
            regs.clear();
            scopes.clear();
            self.spare_values.push(regs);
            self.spare_scopes.push(scopes);
        }
        result
    }

    /// Notes where an error went through, for scripts that know their lines.
    fn trace_error(&mut self, error: &Value, func: &Func, unit: &Unit, code: &Decoded, offset: u32) {
        let object = error.object();
        if object != self.traced {
            // The one before was dealt with outside of scripts.
            self.trace.clear();
            self.traced = object;
        }
        if self.trace.len() < 20
            && let Some(line) = code.line(offset)
            && let Some(file) = unit.abc.strings.get(code.file as usize)
        {
            let place = match func.class {
                Some(class) => format!("{}/{}", self.qualified_name(class), &*func.name),
                None => func.name.to_string(),
            };
            self.trace.push(format!("    at {place} ({file}:{line})"));
        }
    }

    pub fn matches(&self, value: &Value, kind: Kind) -> bool {
        match kind {
            Kind::Any => true,
            Kind::Void => matches!(value, Value::Undefined),
            Kind::Int => self.is_type(value, self.core.int),
            Kind::Uint => self.is_type(value, self.core.uint),
            Kind::Number => value.is_number(),
            Kind::Bool => matches!(value, Value::Bool(_)),
            Kind::Str => matches!(value, Value::Str(_)),
            Kind::Object => !value.is_nothing(),
            Kind::Class(id) => self.is_type(value, id),
        }
    }

    /// Completes a name with the parts that come from the stack.
    fn name(&mut self, frame: &mut Frame, index: u32) -> Res<PropName> {
        let unit = frame.unit;
        let name = pool(&unit.names, index)?;
        if let Some(fixed) = &name.fixed {
            return Ok(fixed.clone());
        }
        let mut attribute = name.attribute;
        let mut own_ns = None;
        let key = match &name.name {
            Some(name) => Key::from_text(name),
            None => {
                let value = frame.pop();
                if let Value::Object(o) = &value
                    && let Native::QName(uri, local) = &self.get(*o).native
                {
                    let (uri, local) = (uri.clone(), local.clone());
                    attribute |= matches!(self.get(*o).slots.first(), Some(Value::Bool(true)));
                    own_ns = Some(match uri {
                        Some(uri) => {
                            Rc::new([self.namespace(crate::vm::NsKind::Public, &uri)]) as Rc<[_]>
                        }
                        None => Rc::new([]),
                    });
                    Key::from_text(&local)
                } else {
                    self.to_key(&value)?
                }
            }
        };
        let ns: Rc<[_]> = match &name.ns {
            Some(ns) => ns.clone(),
            None => {
                let value = frame.pop();
                Rc::new([self.namespace_of(&value)?])
            }
        };
        let ns = own_ns.unwrap_or(ns);
        let mut result = PropName::new(ns, key);
        result.attribute = attribute;
        Ok(result)
    }

    /// Dictionaries use objects themselves as keys instead of their text.
    fn dictionary_key(&self, frame: &Frame, index: u32) -> Option<Key> {
        let name = frame.unit.names.get(index as usize)?;
        if name.name.is_some() || name.ns.is_none() {
            return None;
        }
        let key = frame.regs[frame.sp - 1].object()?;
        let target = frame.regs[frame.sp - 2].object()?;
        let is_dictionary = matches!(self.get(target).native, Native::Dictionary);
        (is_dictionary && !matches!(self.get(key).native, Native::QName(..)))
            .then_some(Key::Object(key))
    }

    pub fn to_key(&mut self, value: &Value) -> Res<Key> {
        Ok(match value {
            Value::Int(i) if *i >= 0 => Key::Index(*i as u32),
            Value::Uint(u) if *u != u32::MAX => Key::Index(*u),
            Value::Number(n) if *n >= 0.0 && *n < u32::MAX as f64 && n.fract() == 0.0 => {
                Key::Index(*n as u32)
            }
            Value::Str(s) => Key::from_text(s),
            _ => Key::from_text(&self.to_str(value)?),
        })
    }

    /// Finds the object on the scope chain that has a name.
    fn find_scope(&mut self, frame: &Frame, name: &PropName) -> Res<Option<Value>> {
        Ok(self.search_scopes(frame, name)?.map(|(_, value)| value))
    }

    /// Like `find_scope`, but remembers the answer.
    fn find_at(&mut self, frame: &Frame, site: &Site) -> Res<Option<Value>> {
        if let Some(found) = &*site.found.borrow()
            && found.tables == self.next_table
            && found.count == frame.scopes.len()
            && Rc::ptr_eq(&found.saved, &frame.func.scope)
            && self.same_tables(&frame.scopes, &found.local)
        {
            return Ok(Some(match found.place {
                Place::Saved(index) => found.saved[index].value.clone(),
                Place::Local(index) => frame.scopes[index].value.clone(),
                Place::Global(object) => Value::Object(object),
            }));
        }
        let Some((place, value)) = self.search_scopes(frame, &site.name)? else { return Ok(None) };
        // Properties added while running can go away again.
        let lasting = matches!(place, Place::Global(_)) || self.has_trait(&value, &site.name);
        if lasting
            && !frame.func.scope.iter().any(|s| s.with)
            && let Some(local) = self.tables_of(&frame.scopes)
        {
            *site.found.borrow_mut() = Some(Found {
                tables: self.next_table,
                saved: frame.func.scope.clone(),
                local,
                count: frame.scopes.len(),
                place,
            });
        }
        Ok(Some(value))
    }

    fn same_tables(&self, scopes: &[Scope], tables: &[u32; MAX_LOCAL]) -> bool {
        scopes.iter().zip(tables).all(|(scope, table)| {
            !scope.with && scope.value.object().is_some_and(|o| self.get(o).kind() == *table)
        })
    }

    /// Identifies the kinds of objects in a list of scopes, unless it has
    /// something unusual in it.
    fn tables_of(&self, scopes: &[Scope]) -> Option<[u32; MAX_LOCAL]> {
        let mut tables = [0; MAX_LOCAL];
        for (index, scope) in scopes.iter().enumerate() {
            let object = scope.value.object().filter(|_| !scope.with)?;
            *tables.get_mut(index)? = self.get(object).kind();
        }
        Some(tables)
    }

    fn search_scopes(&mut self, frame: &Frame, name: &PropName) -> Res<Option<(Place, Value)>> {
        let saved = frame.func.scope.clone();
        let count = saved.len() + frame.scopes.len();
        for (index, scope) in saved.iter().chain(&frame.scopes).rev().enumerate() {
            let is_global = index + 1 == count;
            let found = if scope.with && xml::is_xml(self, &scope.value) {
                xml::has(self, &scope.value, name)
                    || self.has_trait(&scope.value, name)
                    || self.find_dynamic(&scope.value, &name.key).is_some()
            } else if scope.with || is_global {
                self.has_property(&scope.value, name)?
            } else {
                self.has_trait(&scope.value, name)
            };
            if found {
                let at = count - 1 - index;
                let place = match at.checked_sub(saved.len()) {
                    Some(at) => Place::Local(at),
                    None => Place::Saved(at),
                };
                return Ok(Some((place, scope.value.clone())));
            }
        }
        let global = self.find_global(frame.unit.domain, name)?;
        Ok(global.map(|o| (Place::Global(o), Value::Object(o))))
    }

    fn find_strict(&mut self, frame: &Frame, name: &PropName) -> Res<Value> {
        match self.find_scope(frame, name)? {
            Some(value) => Ok(value),
            None => Err(self.undefined(name)),
        }
    }

    fn undefined(&mut self, name: &PropName) -> Throw {
        let message = format!("Variable {} is not defined.", name.text());
        self.error("ReferenceError", 1065, &message)
    }

    fn super_property(&mut self, frame: &Frame, this: &Value, name: &PropName) -> Res<Option<(Rc<crate::vm::VTable>, Prop)>> {
        if this.is_nothing() {
            return Err(self.type_error(
                1009,
                "Cannot access a property or method of a null object reference.",
            ));
        }
        let base = frame.func.class.and_then(|c| self.class(c).base);
        let Some(base) = base else { return Ok(None) };
        let vt = self.class(base).instance.clone();
        let Key::Str(text) = &name.key else { return Ok(None) };
        Ok(vt.find(&name.ns, text).map(|prop| (vt, prop)))
    }

    fn missing(&mut self, target: &Value, name: &PropName) -> Throw {
        let message = format!(
            "Property {} not found on {} and there is no default value.",
            name.text(),
            self.describe_type(target)
        );
        self.error("ReferenceError", 1069, &message)
    }

    fn call_super(&mut self, frame: &mut Frame, op: Raw) -> Res<Value> {
        let args = frame.pop_many(op.b);
        let name = self.name(frame, op.a)?;
        let this = frame.pop();
        match self.super_property(frame, &this, &name)? {
            Some((vt, Prop::Method(m))) => self.call(&vt.methods[m as usize], &this, &args),
            Some((vt, prop)) => {
                let function = self.get_trait(&this, &vt, prop, &name)?;
                self.call_value(&function, &this, &args)
            }
            None => match self.find_dynamic(&this, &name.key) {
                Some(function) => self.call_value(&function, &this, &args),
                None => Err(self.missing(&this, &name)),
            },
        }
    }

    fn check_time(&mut self) -> Res<()> {
        if self.deadline.is_some_and(|d| Instant::now() > d) {
            return Err(Throw::Fatal(
                "Error #1502: A script has executed for longer than the default timeout period."
                    .into(),
            ));
        }
        Ok(())
    }

    #[inline]
    fn compare(&mut self, a: &Value, b: &Value, code: u8) -> Res<bool> {
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => Ok(compare_numbers(*a, *b, code)),
            (a, b) if a.is_number() && b.is_number() => {
                Ok(compare_numbers(plain_number(a), plain_number(b), code))
            }
            _ => self.compare_others(a, b, code),
        }
    }

    fn compare_others(&mut self, a: &Value, b: &Value, code: u8) -> Res<bool> {
        // Comparisons with NaN are neither true nor false, so the negated
        // jumps are different from the opposite comparison.
        Ok(match code {
            0x13 | 0xAB => self.equals(a, b)?,
            0x14 => !self.equals(a, b)?,
            0x19 | 0xAC => self.strict_equals(a, b),
            0x1A => !self.strict_equals(a, b),
            0x15 | 0xAD => self.less(a, b, true)? == Some(true),
            0x0C => self.less(a, b, true)? != Some(true),
            0x17 | 0xAF => self.less(b, a, false)? == Some(true),
            0x0E => self.less(b, a, false)? != Some(true),
            0x16 | 0xAE => self.less(b, a, false)? == Some(false),
            0x0D => self.less(b, a, false)? != Some(false),
            0x18 | 0xB0 => self.less(a, b, true)? == Some(false),
            _ => self.less(a, b, true)? != Some(false),
        })
    }

    fn memory(&mut self, address: i32, size: usize, write: Option<[u8; 8]>) -> Res<[u8; 8]> {
        let mut out = [0; 8];
        if let Some(memory) = self.domain_memory
            && let Native::Bytes(bytes) = &mut self.get_mut(memory).native
            && let Ok(start) = usize::try_from(address)
            && let Some(slice) = bytes.data.get_mut(start..start + size)
        {
            match write {
                Some(data) => slice.copy_from_slice(&data[..size]),
                None => out[..size].copy_from_slice(slice),
            }
            return Ok(out);
        }
        Err(self.error("RangeError", 1506, "The specified range is invalid."))
    }

    fn execute(&mut self, f: &mut Frame, code: &Decoded) -> Res<Value> {
        loop {
            let op = code.ops[f.pc];
            f.pc += 1;
            match op {
                Op::Move { to, of } => f.set(to, f.at(of).clone()),
                Op::Load { to, constant } => f.set(to, code.constants[constant as usize].clone()),
                Op::Add { to, a, b } => {
                    let value = match (f.at(a), f.at(b)) {
                        (Value::Number(a), Value::Number(b)) => Value::Number(a + b),
                        (a, b) => self.add_values(a, b)?,
                    };
                    f.set(to, value);
                }
                Op::Sub { to, a, b } => self.calculate(f, to, a, b, |a, b| a - b)?,
                Op::Mul { to, a, b } => self.calculate(f, to, a, b, |a, b| a * b)?,
                Op::Div { to, a, b } => self.calculate(f, to, a, b, |a, b| a / b)?,
                Op::Rem { to, a, b } => self.calculate(f, to, a, b, |a, b| a % b)?,
                Op::AddNumber { to, a, number } => {
                    let number = code.numbers[number as usize];
                    let value = match f.at(a) {
                        Value::Number(a) => Value::Number(a + number),
                        Value::Int(a) => Value::Number(*a as f64 + number),
                        a => self.add_values(a, &Value::Number(number))?,
                    };
                    f.set(to, value);
                }
                Op::SubNumber { to, a, number } => {
                    let a = self.number_at(f, a)?;
                    f.set(to, Value::Number(a - code.numbers[number as usize]));
                }
                Op::MulNumber { to, a, number } => {
                    let a = self.number_at(f, a)?;
                    f.set(to, Value::Number(a * code.numbers[number as usize]));
                }
                Op::DivNumber { to, a, number } => {
                    let a = self.number_at(f, a)?;
                    f.set(to, Value::Number(a / code.numbers[number as usize]));
                }
                Op::Step { to, a, by } => {
                    let a = self.whole_at(f, a)?;
                    f.set(to, Value::Int(a.wrapping_add(by)));
                }
                Op::Bits { code, to, a, b } => {
                    let a = self.whole_at(f, a)?;
                    let b = self.whole_at(f, b)?;
                    f.set(
                        to,
                        match code {
                            0xA5 => Value::Int(a.wrapping_shl(b as u32)),
                            0xA6 => Value::Int(a.wrapping_shr(b as u32)),
                            0xA7 => Value::Uint((a as u32).wrapping_shr(b as u32)),
                            0xA8 => Value::Int(a & b),
                            0xA9 => Value::Int(a | b),
                            0xAA => Value::Int(a ^ b),
                            0xC5 => Value::Int(a.wrapping_add(b)),
                            0xC6 => Value::Int(a.wrapping_sub(b)),
                            _ => Value::Int(a.wrapping_mul(b)),
                        },
                    );
                }
                Op::Negate { to, a } => {
                    let a = self.number_at(f, a)?;
                    f.set(to, Value::Number(-a));
                }
                Op::Not { to, a } => f.set(to, Value::Bool(!f.at(a).to_bool())),
                Op::Compare { code, to, a, b } => {
                    let result = self.compare(f.at(a), f.at(b), code)?;
                    f.set(to, Value::Bool(result));
                }
                Op::Convert { to, a, kind } => {
                    let value = match kind {
                        Known::Int => Value::Int(self.whole_at(f, a)?),
                        Known::Uint => Value::Uint(self.whole_at(f, a)? as u32),
                        Known::Number => Value::Number(self.number_at(f, a)?),
                        Known::Bool => Value::Bool(f.at(a).to_bool()),
                        _ => f.at(a).clone(),
                    };
                    f.set(to, value);
                }
                Op::Coerce { to, a, name } => {
                    let known = f.unit.names.get(name as usize).and_then(|n| n.known_kind());
                    if known.is_some_and(|kind| self.fits(f.at(a), kind)) {
                        if to != a {
                            f.set(to, f.at(a).clone());
                        }
                        continue;
                    }
                    let value = self.coerce(f.at(a).clone(), f.unit, name)?;
                    f.set(to, value);
                }

                Op::Jump { target } => self.jump(f, target)?,
                Op::Test { a, wanted, target } => {
                    if f.at(a).to_bool() == wanted {
                        self.jump(f, target)?;
                    }
                }
                Op::If { code, a, b, target } => {
                    if self.compare(f.at(a), f.at(b), code)? {
                        self.jump(f, target)?;
                    }
                }
                Op::IfNumber { code: kind, a, number, target } => {
                    let number = code.numbers[number as usize];
                    let result = match f.at(a) {
                        Value::Int(a) => compare_numbers(*a as f64, number, kind),
                        Value::Number(a) => compare_numbers(*a, number, kind),
                        a => self.compare(a, &Value::Number(number), kind)?,
                    };
                    if result {
                        self.jump(f, target)?;
                    }
                }
                Op::Switch { a, table } => {
                    let index = self.whole_at(f, a)?;
                    let targets = &code.switches[table as usize];
                    let case = usize::try_from(index).ok().and_then(|i| targets.get(i + 1));
                    let target = *case.unwrap_or(&targets[0]);
                    self.jump(f, target)?;
                }

                Op::Get { to, of, site } => {
                    let name = &code.sites[site as usize].name;
                    let target = f.at(of);
                    let value = match self.known_slot(target, name) {
                        Some(value) => value.clone(),
                        None => self.get_property(target, name)?,
                    };
                    f.set(to, value);
                }
                Op::Set { of, value, site, init } => {
                    let name = &code.sites[site as usize].name;
                    self.write(f.at(of), name, f.at(value).clone(), init)?;
                }
                Op::Index { to, of, key, at, name } => {
                    let item = f.at(of).object().zip(list_index(f.at(key))).and_then(|(list, index)| {
                        match &self.get(list).native {
                            Native::Array(items) => items.get(index).cloned().flatten(),
                            Native::Vector(vector) => vector.items.get(index).cloned(),
                            _ => None,
                        }
                    });
                    let value = match item {
                        Some(item) => item,
                        None => {
                            let (target, key) = (f.at(of).clone(), f.at(key).clone());
                            f.set(at, target);
                            f.set(at + 1, key);
                            f.sp = at as usize + 2;
                            self.plain(f, Raw { code: 0x66, a: name, b: 0, site: NONE }, code)?;
                            f.pop()
                        }
                    };
                    f.set(to, value);
                }
                Op::SetIndex { of, key, value, at, name } => {
                    if let Some(list) = f.at(of).object()
                        && let Some(index) = list_index(f.at(key))
                        && let Native::Array(items) = &mut self.get_mut(list).native
                        && let Some(item) = items.get_mut(index)
                    {
                        *item = Some(f.at(value).clone());
                        continue;
                    }
                    if let Some(list) = f.at(of).object()
                        && let Some(index) = list_index(f.at(key))
                        && let Native::Vector(vector) = &self.get(list).native
                        && self.fits(f.at(value), vector.kind)
                        && let Native::Vector(vector) = &mut self.get_mut(list).native
                        && let Some(item) = vector.items.get_mut(index)
                    {
                        *item = f.at(value).clone();
                        continue;
                    }
                    let all = [of, key, value].map(|reg| f.at(reg).clone());
                    for (reg, value) in (at..).zip(all) {
                        f.set(reg, value);
                    }
                    f.sp = at as usize + 3;
                    self.plain(f, Raw { code: 0x61, a: name, b: 0, site: NONE }, code)?;
                }
                Op::Slot { to, of, slot } => {
                    let Value::Object(o) = f.at(of) else { return Err(self.null_target()) };
                    let value = self.get(*o).slots.get(slot as usize).cloned().unwrap_or_default();
                    f.set(to, value);
                }
                Op::SetSlot { of, value, slot } => {
                    if f.at(of).is_nothing() {
                        return Err(self.null_target());
                    }
                    self.set_slot(f.at(of), slot, f.at(value).clone())?;
                }
                Op::Lex { to, site } => {
                    let site = &code.sites[site as usize];
                    let Some(target) = self.find_at(f, site)? else {
                        return Err(self.undefined(&site.name));
                    };
                    let value = match self.known_slot(&target, &site.name) {
                        Some(value) => value.clone(),
                        None => self.get_property(&target, &site.name)?,
                    };
                    f.set(to, value);
                }
                Op::Find { to, site, strict } => {
                    let site = &code.sites[site as usize];
                    let found = match self.find_at(f, site)? {
                        Some(found) => found,
                        None if strict => return Err(self.undefined(&site.name)),
                        None => f.global(),
                    };
                    f.set(to, found);
                }
                Op::PushScope { of, with } => {
                    let value = f.at(of).clone();
                    if value.is_nothing() {
                        return Err(self.null_error(&value));
                    }
                    f.scopes.push(Scope { value, with });
                }
                Op::PopScope => drop(f.scopes.pop()),
                Op::ScopeAt { to, index } => {
                    let value = f.scopes.get(index as usize).map(|s| s.value.clone());
                    f.set(to, value.unwrap_or_default());
                }

                Op::CallSite { to, this, args, count, site } => {
                    let name = &code.sites[site as usize].name;
                    let result = self.call_property(f.at(this), name, f.list(args, count))?;
                    f.put(to, result);
                }
                Op::Call { to, of, this, args, count } => {
                    let global;
                    let this = match f.at(this) {
                        Value::Undefined | Value::Null => {
                            global = f.global();
                            &global
                        }
                        this => this,
                    };
                    let result = self.call_value(f.at(of), this, f.list(args, count))?;
                    f.put(to, result);
                }
                Op::New { to, of, args, count } => {
                    let result = self.construct_value(f.at(of), f.list(args, count))?;
                    f.set(to, result);
                }
                Op::NewSite { to, of, args, count, site } => {
                    let name = &code.sites[site as usize].name;
                    let callee = self.get_property(f.at(of), name)?;
                    if !self.is_callable(&callee) {
                        let message = format!("{} is not a constructor.", name.text());
                        return Err(self.type_error(1115, &message));
                    }
                    let result = self.construct_value(&callee, f.list(args, count))?;
                    f.set(to, result);
                }
                Op::Super { this, args, count } => {
                    if let Some(base) = f.func.class.and_then(|c| self.class(c).base) {
                        self.construct_on(base, f.at(this), f.list(args, count))?;
                    }
                }
                Op::Return { of } => return Ok(std::mem::take(&mut f.regs[of as usize])),
                Op::ReturnNothing => return Ok(Value::Undefined),
                Op::Throw { of } => return Err(Throw::Value(f.at(of).clone())),
                Op::Plain { index, top } => {
                    f.sp = top as usize;
                    self.plain(f, code.plain[index as usize], code)?;
                }
                Op::Broken => return Err(Throw::Fatal("a script's instructions do not fit together".into())),
            }
        }
    }

    /// Arithmetic on two values that are nearly always numbers.
    #[inline(always)]
    fn calculate(&mut self, f: &mut Frame, to: Reg, a: Reg, b: Reg, sum: impl Fn(f64, f64) -> f64) -> Res<()> {
        let result = match (f.at(a), f.at(b)) {
            (Value::Number(a), Value::Number(b)) => sum(*a, *b),
            (a, b) => {
                let a = self.to_number(a)?;
                sum(a, self.to_number(b)?)
            }
        };
        f.set(to, Value::Number(result));
        Ok(())
    }

    #[inline(always)]
    fn number_at(&mut self, f: &Frame, reg: Reg) -> Res<f64> {
        match f.at(reg) {
            Value::Number(n) => Ok(*n),
            Value::Int(n) => Ok(*n as f64),
            value => self.to_number(value),
        }
    }

    #[inline(always)]
    fn whole_at(&mut self, f: &Frame, reg: Reg) -> Res<i32> {
        match f.at(reg) {
            Value::Int(n) => Ok(*n),
            value => self.to_i32(value),
        }
    }

    #[cold]
    fn null_target(&mut self) -> Throw {
        self.null_error(&Value::Null)
    }

    /// Runs an instruction the way Flash describes it, on a stack.
    fn plain(&mut self, f: &mut Frame, op: Raw, code: &Decoded) -> Res<()> {
        match op.code {
            0x78 => {
                let value = f.top();
                if !xml::is_xml(self, &value) {
                    let what = self.describe_type(&value);
                    let message = format!("Filter operator not supported on type {what}.");
                    return Err(self.type_error(1123, &message));
                }
            }
            0x04 => {
                let name = self.name(f, op.a)?;
                let this = f.pop();
                let value = match self.super_property(f, &this, &name)? {
                    Some((vt, prop)) => self.get_trait(&this, &vt, prop, &name)?,
                    None => match self.find_dynamic(&this, &name.key) {
                        Some(value) => value,
                        None => return Err(self.missing(&this, &name)),
                    },
                };
                f.push(value);
            }
            0x05 => {
                let value = f.pop();
                let name = self.name(f, op.a)?;
                let this = f.pop();
                match self.super_property(f, &this, &name)? {
                    Some((vt, prop)) => self.set_trait(&this, &vt, prop, &name, value, false)?,
                    None => return Err(self.missing(&this, &name)),
                }
            }
            0x06 | 0x07 => {
                // Holds until the function returns.
                let space = if op.code == 0x06 {
                    pool(&f.unit.abc.strings, op.a)?.clone()
                } else {
                    let value = f.pop();
                    let ns = self.namespace_of(&value)?;
                    self.ns_names[ns.0 as usize].1.clone()
                };
                let old = std::mem::replace(&mut self.xml.default_space, space);
                f.outer_space.get_or_insert(old);
            }
            0x1E => {
                let index = f.pop();
                let index = self.to_i32(&index)? as usize;
                let target = f.pop();
                let name = self.name_at(&target, index)?;
                f.push(name);
            }
            0x23 => {
                let index = f.pop();
                let index = self.to_i32(&index)? as usize;
                let target = f.pop();
                let value = self.value_at(&target, index)?;
                f.push(value);
            }
            0x1F => {
                let index = f.pop();
                let index = self.to_i32(&index)? as usize;
                let target = f.pop();
                let next = self.next_index(&target, index)?;
                f.push(next as i32);
            }
            0x32 => {
                let mut target = f.regs[op.a as usize].clone();
                let index = self.to_i32(&f.regs[op.b as usize].clone())? as usize;
                let mut next = 0;
                if index == 0 {
                    // Start with the object, then go up its prototypes.
                    while !target.is_nothing() {
                        next = self.next_index(&target, 0)?;
                        if next != 0 {
                            break;
                        }
                        target = self.prototype_of(&target);
                    }
                } else if !target.is_nothing() {
                    next = self.next_index(&target, index)?;
                    while next == 0 {
                        target = self.prototype_of(&target);
                        if target.is_nothing() {
                            break;
                        }
                        next = self.next_index(&target, 0)?;
                    }
                }
                f.regs[op.a as usize] = if next == 0 { Value::Null } else { target };
                f.regs[op.b as usize] = Value::Int(next as i32);
                f.push(next != 0);
            }

            0x2B => {
                let (b, a) = (f.pop(), f.pop());
                f.push(b);
                f.push(a);
            }
            0x31 => {
                let ns = *pool(&f.unit.namespaces, op.a)?;
                let value = self.new_namespace(ns);
                f.push(value);
            }

            0x35..=0x39 => {
                let address = f.pop();
                let address = self.to_i32(&address)?;
                let size = [1, 2, 4, 4, 8][op.code as usize - 0x35];
                let b = self.memory(address, size, None)?;
                let word = [b[0], b[1], b[2], b[3]];
                f.push(match op.code {
                    0x35 => Value::Int(b[0] as i32),
                    0x36 => Value::Int(u16::from_le_bytes([b[0], b[1]]) as i32),
                    0x37 => Value::Int(i32::from_le_bytes(word)),
                    0x38 => Value::Number(f32::from_le_bytes(word) as f64),
                    _ => Value::Number(f64::from_le_bytes(b)),
                });
            }
            0x3A..=0x3E => {
                let address = f.pop();
                let address = self.to_i32(&address)?;
                let value = f.pop();
                let mut bytes = [0; 8];
                let size = [1, 2, 4, 4, 8][op.code as usize - 0x3A];
                match op.code {
                    0x3D => {
                        let value = self.to_number(&value)? as f32;
                        bytes[..4].copy_from_slice(&value.to_le_bytes());
                    }
                    0x3E => bytes = self.to_number(&value)?.to_le_bytes(),
                    _ => {
                        let value = self.to_i32(&value)?;
                        bytes[..4].copy_from_slice(&value.to_le_bytes());
                    }
                }
                self.memory(address, size, Some(bytes))?;
            }
            0x50..=0x52 => {
                let value = f.pop();
                let value = self.to_i32(&value)?;
                f.push(match op.code {
                    0x50 => value << 31 >> 31,
                    0x51 => value as i8 as i32,
                    _ => value as i16 as i32,
                });
            }

            0x40 => {
                let info = pool(&f.unit.abc.methods, op.a)?;
                let mut scope = f.func.scope.to_vec();
                scope.extend_from_slice(&f.scopes);
                let func = Func {
                    code: Code::Abc(f.unit.clone(), op.a),
                    name: pool(&f.unit.abc.strings, info.name)?.clone(),
                    scope: Rc::new(scope),
                    class: f.func.class,
                    is_method: false,
                };
                let function = self.new_function(Rc::new(func), None);
                f.push(function);
            }
            0x43 => {
                let args = f.pop_many(op.b);
                let this = f.pop();
                let vt = self.vtable(&this);
                let method = vt.and_then(|vt| vt.methods.get(op.a as usize).cloned());
                let Some(method) = method else {
                    return Err(Throw::Fatal("a script calls a missing method".into()));
                };
                let result = self.call(&method, &this, &args)?;
                f.push(result);
            }
            0x44 => {
                let args = f.pop_many(op.b);
                let this = f.pop();
                let func = Func {
                    code: Code::Abc(f.unit.clone(), op.a),
                    name: Str::new(""),
                    scope: f.func.scope.clone(),
                    class: f.func.class,
                    is_method: true,
                };
                let result = self.call(&Rc::new(func), &this, &args)?;
                f.push(result);
            }
            0x45 => {
                let result = self.call_super(f, op)?;
                f.push(result);
            }
            0x4E => drop(self.call_super(f, op)?),
            0x46 | 0x4C | 0x4F => {
                let args = f.pop_many(op.b);
                let key = self.dictionary_key(f, op.a);
                let name = match key {
                    Some(key) => {
                        f.pop();
                        PropName::new(Rc::new([PUBLIC]), key)
                    }
                    None => self.name(f, op.a)?,
                };
                let target = f.pop();
                let result = if op.code == 0x4C {
                    let function = self.get_property(&target, &name)?;
                    self.call_value(&function, &Value::Null, &args)?
                } else {
                    self.call_property(&target, &name, &args)?
                };
                if op.code != 0x4F {
                    f.push(result);
                }
            }
            0x4A => {
                let args = f.pop_many(op.b);
                let name = &self.name(f, op.a)?;
                let target = f.pop();
                let callee = self.get_property(&target, name)?;
                if !self.is_callable(&callee) {
                    let message = format!("{} is not a constructor.", name.text());
                    return Err(self.type_error(1115, &message));
                }
                let result = self.construct_value(&callee, &args)?;
                f.push(result);
            }
            0x53 => {
                let args = f.pop_many(op.a);
                let base = f.pop();
                let kind = match args.first() {
                    None | Some(Value::Undefined | Value::Null) => Kind::Any,
                    Some(value) => match self.class_id(value) {
                        Some(id) => self.kind_of_class(id),
                        None => Kind::Any,
                    },
                };
                if self.class_id(&base) != Some(self.core.vector) {
                    return Err(self.type_error(1127, "Type application attempted on a non-parameterized type."));
                }
                let class = self.vector_class(kind);
                f.push(self.class(class).object);
            }
            0x55 => {
                let items = f.pop_many(op.a.saturating_mul(2));
                let object = self.new_object();
                for pair in items.as_chunks::<2>().0 {
                    let key = self.to_key(&pair[0])?;
                    self.get_mut(object).table_mut().set(key, pair[1].clone());
                }
                f.push(object);
            }
            0x56 => {
                let items = f.pop_many(op.a);
                let array = self.new_array(items);
                f.push(array);
            }
            0x57 => {
                let activation = self.new_activation(f.unit, f.method, &code.traits, 0)?;
                f.push(activation);
            }
            0x58 => {
                let base = f.pop();
                let mut scope = f.func.scope.to_vec();
                scope.extend_from_slice(&f.scopes);
                let class = self.new_class(f.unit, op.a, &base, &scope)?;
                f.push(class);
            }
            0x5A => {
                let Some(traits) = code.catch_traits.get(op.a as usize) else {
                    return Err(Throw::Fatal("a script has a broken catch block".into()));
                };
                let scope = self.new_activation(f.unit, f.method, traits, op.a + 1)?;
                f.push(scope);
            }
            0x59 => {
                let name = self.name(f, op.a)?;
                let target = f.pop();
                if let Some(found) = xml::descendants(self, &target, name) {
                    f.push(found);
                    return Ok(());
                }
                let message = format!(
                    "Descendants operator (..) not supported on type {}",
                    self.describe_type(&target)
                );
                return Err(self.type_error(1016, &message));
            }

            0x5D | 0x5E => {
                let name = self.name(f, op.a)?;
                let found = if op.code == 0x5D {
                    self.find_strict(f, &name)?
                } else {
                    let found = self.find_scope(f, &name)?;
                    found.unwrap_or_else(|| f.global())
                };
                f.push(found);
            }
            0x5F => {
                let name = self.name(f, op.a)?;
                let global = self.find_global(f.unit.domain, &name)?;
                f.push(global.map_or(Value::Undefined, Value::Object));
            }
            0x60 => {
                return Err(Throw::Fatal("a script looks up an incomplete name".into()));
            }
            0x61 | 0x68 => {
                let value = f.pop();
                let key = self.dictionary_key(f, op.a);
                if let Some(key) = key {
                    f.pop();
                    if let Value::Object(target) = f.pop() {
                        self.get_mut(target).table_mut().set(key, value);
                    }
                    return Ok(());
                }
                let name = self.name(f, op.a)?;
                let target = f.pop();
                self.write(&target, &name, value, op.code == 0x68)?;
            }
            0x64 => {
                let global = f.global();
                f.push(global);
            }
            0x67 => {
                let value = f.func.scope.get(op.a as usize).map(|s| s.value.clone());
                f.push(value.unwrap_or_default());
            }
            0x66 => {
                let name = match self.dictionary_key(f, op.a) {
                    Some(key) => {
                        f.pop();
                        PropName::new(Rc::new([PUBLIC]), key)
                    }
                    None => self.name(f, op.a)?,
                };
                let target = f.pop();
                let value = self.get_property(&target, &name)?;
                f.push(value);
            }
            0x6A => {
                let name = match self.dictionary_key(f, op.a) {
                    Some(key) => {
                        f.pop();
                        PropName::new(Rc::new([PUBLIC]), key)
                    }
                    None => self.name(f, op.a)?,
                };
                let target = f.pop();
                let deleted = self.delete_property(&target, &name)?;
                f.push(deleted);
            }
            0x6E => {
                let Value::Object(o) = f.global() else { return Err(self.null_target()) };
                let slot = (op.a as usize).wrapping_sub(1);
                let value = self.get(o).slots.get(slot).cloned().unwrap_or_default();
                f.push(value);
            }
            0x6F => {
                let value = f.pop();
                let target = f.global();
                if target.is_nothing() {
                    return Err(self.null_target());
                }
                self.set_slot(&target, op.a.wrapping_sub(1), value)?;
            }

            0x70 => {
                let value = f.pop();
                let value = self.to_str(&value)?;
                f.push(value);
            }
            0x71 | 0x72 => {
                let value = f.pop();
                if op.code == 0x71
                    && let Some(markup) = xml::to_markup(self, &value)
                {
                    f.push(markup);
                    return Ok(());
                }
                let text = self.to_str(&value)?;
                f.push(crate::builtins::escape_xml(&text, op.code == 0x72));
            }
            0x77 => {
                let top = f.top();
                if top.is_nothing() {
                    return Err(self.null_error(&top));
                }
            }
            0x85 => {
                let value = f.pop();
                let value = self.coerce_kind(value, Kind::Str)?;
                f.push(value);
            }
            0x89 => {
                if matches!(f.top(), Value::Undefined) {
                    f.pop();
                    f.push(Value::Null);
                }
            }
            0x86 | 0xB2 => {
                // Checking a type by name must run the script defining it.
                let unit = f.unit;
                let name = pool(&unit.names, op.a)?;
                if let Some(fixed) = &name.fixed
                    && op.a != 0
                    && !name.is_resolved()
                {
                    self.find_scope(f, fixed)?;
                }
                let kind = self.resolve_kind(f.unit, op.a)?;
                let value = f.pop();
                let matches = self.matches(&value, kind);
                f.push(if op.code == 0xB2 {
                    Value::Bool(matches)
                } else if matches {
                    value
                } else {
                    Value::Null
                });
            }
            0x87 | 0xB3 => {
                let class = f.pop();
                let value = f.pop();
                let Some(id) = self.class_id(&class) else {
                    if class.is_nothing() {
                        return Err(self.type_error(
                            1009,
                            "Cannot access a property or method of a null object reference.",
                        ));
                    }
                    return Err(self.type_error(1041, "The right-hand side of operator must be a class."));
                };
                let matches = self.is_type(&value, id);
                f.push(if op.code == 0xB3 {
                    Value::Bool(matches)
                } else if matches {
                    value
                } else {
                    Value::Null
                });
            }
            0xB1 => {
                let class = f.pop();
                let value = f.pop();
                let result = self.instance_of(&value, &class)?;
                f.push(result);
            }
            0xB4 => {
                let target = f.pop();
                let key = f.pop();
                let result = self.is_in(&key, &target)?;
                f.push(result);
            }

            0x95 => {
                let value = f.pop();
                f.push(Value::str(self.type_of(&value)));
            }
            0x97 => {
                let value = f.pop();
                let value = self.to_i32(&value)?;
                f.push(!value);
            }
            0xC4 => {
                let value = f.pop();
                let value = self.to_i32(&value)?;
                f.push(value.wrapping_neg());
            }
            other => {
                return Err(Throw::Fatal(format!("unknown script instruction {other:#04x}")));
            }
        }
        Ok(())
    }

    fn jump(&mut self, f: &mut Frame, target: u32) -> Res<()> {
        let backwards = (target as usize) < f.pc;
        f.pc = target as usize;
        if backwards {
            self.steps = self.steps.wrapping_add(1);
            if self.steps.is_multiple_of(4096) {
                self.check_time()?;
            }
        }
        Ok(())
    }

    fn write(&mut self, target: &Value, name: &PropName, value: Value, init: bool) -> Res<()> {
        if init { self.init_property(target, name, value) } else { self.set_property(target, name, value) }
    }

    fn prototype_of(&self, value: &Value) -> Value {
        match value {
            Value::Object(o) => self.get(*o).proto.map_or(Value::Null, Value::Object),
            _ => Value::Null,
        }
    }

    // ----- Looping over properties -----

    /// Position after `index`, or 0 at the end. Array items come first.
    pub fn next_index(&mut self, target: &Value, index: usize) -> Res<usize> {
        let Value::Object(o) = target else { return Ok(0) };
        if self.is_proxy(target) {
            let name = PropName::new(Rc::new([crate::vm::PROXY]), Key::Str(Str::new("nextNameIndex")));
            let next = self.call_property(target, &name, &[Value::Int(index as i32)])?;
            return Ok(self.to_i32(&next)?.max(0) as usize);
        }
        let object = self.get(*o);
        let items = match &object.native {
            Native::Array(items) => {
                if let Some(next) = (index..items.len()).find(|&i| items[i].is_some()) {
                    return Ok(next + 1);
                }
                items.len()
            }
            Native::Xml(_) | Native::XmlList(_) => {
                return Ok(if index < xml::length(self, target) { index + 1 } else { 0 });
            }
            Native::Vector(vector) if index < vector.items.len() => return Ok(index + 1),
            Native::Vector(vector) => vector.items.len(),
            _ => 0,
        };
        let next = object.table.as_ref().map_or(0, |t| t.next(index.max(items) - items));
        Ok(if next == 0 { 0 } else { next + items })
    }

    fn item_count(&self, object: crate::value::Obj) -> usize {
        match &self.get(object).native {
            Native::Array(items) => items.len(),
            Native::Vector(vector) => vector.items.len(),
            Native::Xml(_) => 1,
            Native::XmlList(list) => list.items.len(),
            _ => 0,
        }
    }

    pub fn name_at(&mut self, target: &Value, index: usize) -> Res<Value> {
        let Value::Object(o) = target else { return Ok(Value::Undefined) };
        if self.is_proxy(target) {
            let name = PropName::new(Rc::new([crate::vm::PROXY]), Key::Str(Str::new("nextName")));
            return self.call_property(target, &name, &[Value::Int(index as i32)]);
        }
        let items = self.item_count(*o);
        if index <= items {
            return Ok(Value::Int(index as i32 - 1));
        }
        let entry = self.get(*o).table.as_ref().and_then(|t| t.entry(index - items));
        Ok(entry.map(|e| e.key.to_value()).unwrap_or_default())
    }

    pub fn value_at(&mut self, target: &Value, index: usize) -> Res<Value> {
        let Value::Object(o) = target else { return Ok(Value::Undefined) };
        if self.is_proxy(target) {
            let name = PropName::new(Rc::new([crate::vm::PROXY]), Key::Str(Str::new("nextValue")));
            return self.call_property(target, &name, &[Value::Int(index as i32)]);
        }
        if xml::is_xml(self, target) {
            return Ok(xml::item(self, target, index.wrapping_sub(1)));
        }
        let items = self.item_count(*o);
        let object = self.get(*o);
        if index <= items {
            let at = index.wrapping_sub(1);
            return Ok(match &object.native {
                Native::Array(items) => items.get(at).cloned().flatten().unwrap_or_default(),
                Native::Vector(vector) => vector.items.get(at).cloned().unwrap_or_default(),
                _ => Value::Undefined,
            });
        }
        let entry = object.table.as_ref().and_then(|t| t.entry(index - items));
        Ok(entry.map(|e| e.value.clone()).unwrap_or_default())
    }

    // ----- Operators and conversions -----

    fn instance_of(&mut self, value: &Value, class: &Value) -> Res<bool> {
        if !self.is_callable(class) {
            return Err(self.type_error(1040, "The right-hand side of instanceof must be a class or function."));
        }
        let prototype = self.get_property(class, &PropName::public("prototype"))?.object();
        let mut current = match value {
            Value::Undefined | Value::Null => None,
            Value::Object(o) => self.get(*o).proto,
            Value::Int(_) | Value::Uint(_) => Some(self.class(self.core.number).prototype),
            _ => self.class_of(value).map(|c| self.class(c).prototype),
        };
        while let Some(o) = current {
            if Some(o) == prototype {
                return Ok(true);
            }
            current = self.get(o).proto;
        }
        Ok(false)
    }

    fn is_in(&mut self, key: &Value, target: &Value) -> Res<bool> {
        if let (Value::Object(k), Value::Object(t)) = (key, target)
            && matches!(self.get(*t).native, Native::Dictionary)
        {
            return Ok(self.get(*t).table.as_ref().is_some_and(|t| t.has(&Key::Object(*k))));
        }
        let name = PropName::new(Rc::new([PUBLIC]), self.to_key(key)?);
        if target.is_nothing() {
            return Err(self.type_error(
                1009,
                "Cannot access a property or method of a null object reference.",
            ));
        }
        self.has_property(target, &name)
    }

    pub fn type_of(&self, value: &Value) -> &'static str {
        match value {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Int(_) | Value::Uint(_) | Value::Number(_) => "number",
            Value::Str(_) => "string",
            Value::Object(o) => match self.get(*o).native {
                Native::Function(..) => "function",
                Native::Xml(_) | Native::XmlList(_) => "xml",
                _ => "object",
            },
        }
    }

    pub fn add_values(&mut self, a: &Value, b: &Value) -> Res<Value> {
        if a.is_number() && b.is_number() {
            return Ok(Value::Number(self.to_number(a)? + self.to_number(b)?));
        }
        if xml::is_xml(self, a)
            && let Some(both) = xml::join(self, a, b)
        {
            return Ok(both);
        }
        let a = self.to_primitive(a, None)?;
        let b = self.to_primitive(b, None)?;
        if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
            let (a, b) = (self.to_str(&a)?, self.to_str(&b)?);
            if a.len() + b.len() > MAX_TEXT {
                return Err(self.error("Error", 1000, "The system is out of memory."));
            }
            let mut text = String::with_capacity(a.len() + b.len());
            text.push_str(&a);
            text.push_str(&b);
            return Ok(Value::from(text));
        }
        Ok(Value::Number(self.to_number(&a)? + self.to_number(&b)?))
    }

    pub fn strict_equals(&self, a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Object(a), Value::Object(b)) => a == b || self.same_name(*a, *b),
            _ => a.is_number() && b.is_number() && plain_number(a) == plain_number(b),
        }
    }

    /// Two Namespace or QName objects are equal when they mean the same thing.
    fn same_name(&self, a: crate::value::Obj, b: crate::value::Obj) -> bool {
        match (&self.get(a).native, &self.get(b).native) {
            (Native::Namespace(_, a), Native::Namespace(_, b)) => a == b,
            (Native::QName(a, x), Native::QName(b, y)) => a == b && x == y,
            (Native::Xml(a), Native::Xml(b)) => a == b,
            _ => false,
        }
    }

    pub fn equals(&mut self, a: &Value, b: &Value) -> Res<bool> {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) if a == b => return Ok(true),
            (Value::Object(_), Value::Null) | (Value::Null, Value::Object(_)) => {
                let object = a.object().or(b.object());
                let native = object.map(|o| &self.get(o).native);
                if !matches!(native, Some(Native::Xml(_) | Native::XmlList(_))) {
                    return Ok(false);
                }
            }
            _ => {}
        }
        if xml::is_xml(self, a) || xml::is_xml(self, b) {
            return xml::equals(self, a, b);
        }
        Ok(match (a, b) {
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => {
                a.is_nothing() && b.is_nothing()
            }
            (Value::Object(_), Value::Object(_)) | (Value::Str(_), Value::Str(_)) => {
                self.strict_equals(a, b)
            }
            (Value::Object(_), _) => {
                let a = self.to_primitive(a, None)?;
                !a.is_nothing() && self.equals(&a, b)?
            }
            (_, Value::Object(_)) => {
                let b = self.to_primitive(b, None)?;
                !b.is_nothing() && self.equals(a, &b)?
            }
            _ => self.to_number(a)? == self.to_number(b)?,
        })
    }

    /// `a < b`, or `None` if either is not a number.
    pub fn less(&mut self, a: &Value, b: &Value, a_first: bool) -> Res<Option<bool>> {
        if let (Value::Int(a), Value::Int(b)) = (a, b) {
            return Ok(Some(a < b));
        }
        let (x, y);
        if a_first {
            x = self.to_primitive(a, Some(false))?;
            y = self.to_primitive(b, Some(false))?;
        } else {
            y = self.to_primitive(b, Some(false))?;
            x = self.to_primitive(a, Some(false))?;
        }
        if let (Value::Str(x), Value::Str(y)) = (&x, &y) {
            return Ok(Some(x.encode_utf16().lt(y.encode_utf16())));
        }
        let (x, y) = (self.to_number(&x)?, self.to_number(&y)?);
        Ok(if x.is_nan() || y.is_nan() { None } else { Some(x < y) })
    }

    /// `text_first` decides whether toString or valueOf is tried first.
    pub fn to_primitive(&mut self, value: &Value, text_first: Option<bool>) -> Res<Value> {
        let Value::Object(o) = value else { return Ok(value.clone()) };
        let is_date = matches!(self.get(*o).native, Native::Date(_));
        let order = if text_first.unwrap_or(is_date) {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        for method in order {
            let name = PropName::public(method);
            let known = self.has_trait(value, &name) || self.find_dynamic(value, &name.key).is_some();
            if known {
                let result = self.call_property(value, &name, &[])?;
                if result.object().is_none() {
                    return Ok(result);
                }
            }
        }
        let message = format!("Cannot convert {} to primitive.", self.describe_type(value));
        Err(self.type_error(1050, &message))
    }

    pub fn to_number(&mut self, value: &Value) -> Res<f64> {
        Ok(match value {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => *b as u8 as f64,
            Value::Int(i) => *i as f64,
            Value::Uint(u) => *u as f64,
            Value::Number(n) => *n,
            Value::Str(s) => crate::value::parse_number(s),
            Value::Object(_) => {
                let value = self.to_primitive(value, Some(false))?;
                self.to_number(&value)?
            }
        })
    }

    pub fn to_i32(&mut self, value: &Value) -> Res<i32> {
        Ok(match value {
            Value::Int(i) => *i,
            Value::Uint(u) => *u as i32,
            _ => wrap_i32(self.to_number(value)?),
        })
    }

    pub fn to_str(&mut self, value: &Value) -> Res<Str> {
        Ok(match value {
            Value::Undefined => Str::new("undefined"),
            Value::Null => Str::new("null"),
            Value::Bool(b) => Str::new(if *b { "true" } else { "false" }),
            Value::Int(i) => Str::from(i.to_string()),
            Value::Uint(u) => Str::from(u.to_string()),
            Value::Number(n) => Str::from(crate::value::number_to_string(*n)),
            Value::Str(s) => s.clone(),
            Value::Object(_) => {
                let value = self.to_primitive(value, Some(true))?;
                self.to_str(&value)?
            }
        })
    }
}

/// Longest text a script may build.
pub const MAX_TEXT: usize = 1 << 28;

/// A position in a list, if the value is one.
#[inline]
fn list_index(value: &Value) -> Option<usize> {
    match value {
        Value::Int(i) => usize::try_from(*i).ok(),
        Value::Uint(i) => Some(*i as usize),
        Value::Number(n) if *n >= 0.0 && *n <= u32::MAX as f64 && n.fract() == 0.0 => Some(*n as usize),
        _ => None,
    }
}

/// Does what an instruction that compares or jumps asks about two numbers.
#[inline(always)]
fn compare_numbers(a: f64, b: f64, code: u8) -> bool {
    match code {
        0x13 | 0x19 | 0xAB | 0xAC => a == b,
        0x14 | 0x1A => a != b,
        0x15 | 0xAD => a < b,
        0x17 | 0xAF => a > b,
        0x16 | 0xAE => a <= b,
        0x18 | 0xB0 => a >= b,
        // Comparisons with NaN are neither true nor false, so these differ
        // from the opposite comparison.
        0x0C => !matches!(a.partial_cmp(&b), Some(Ordering::Less)),
        0x0E => !matches!(a.partial_cmp(&b), Some(Ordering::Greater)),
        0x0D => !matches!(a.partial_cmp(&b), Some(Ordering::Less | Ordering::Equal)),
        _ => !matches!(a.partial_cmp(&b), Some(Ordering::Greater | Ordering::Equal)),
    }
}

fn plain_number(value: &Value) -> f64 {
    match value {
        Value::Int(i) => *i as f64,
        Value::Uint(u) => *u as f64,
        Value::Number(n) => *n,
        _ => f64::NAN,
    }
}

/// An unknown type resolves to Object. Only a real `Object` catches errors.
fn exception_is_object(unit: &Unit, exception: &Exception) -> bool {
    let name = unit.names.get(exception.type_name as usize).and_then(|n| n.fixed.as_ref());
    name.is_some_and(|n| &*n.text() == "Object")
}
