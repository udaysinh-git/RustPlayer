//! Decodes bytecode and turns it into instructions that name their operands.

use std::cell::RefCell;

use crate::abc::{Exception, Reader, Trait, TraitKind};
use crate::interp::Found;
use crate::value::{HashMap, Value};
use crate::vm::{NONE, PUBLIC, PropName, Unit};

pub struct Decoded {
    pub ops: Vec<Op>,
    /// The instructions as they were, for `Op::Plain`.
    pub plain: Vec<Raw>,
    pub constants: Vec<Value>,
    pub numbers: Vec<f64>,
    /// Byte position of each instruction, for exception ranges.
    pub offsets: Vec<u32>,
    pub switches: Vec<Vec<u32>>,
    /// Exceptions with `target` as an instruction number.
    pub exceptions: Vec<Exception>,
    pub catch_traits: Vec<Vec<Trait>>,
    pub sites: Vec<Site>,
    pub locals: usize,
    /// Registers for the variables and the stack together.
    pub size: usize,
    pub traits: Vec<Trait>,
    /// Name of the source file, if the script says so.
    pub file: u32,
    /// Where each line of source starts, in order of position.
    pub lines: Vec<(u32, u32)>,
}

#[derive(Clone, Copy)]
pub struct Raw {
    pub code: u8,
    pub a: u32,
    pub b: u32,
    /// Its place in `sites`, or `NONE`.
    pub site: u32,
}

/// An instruction that looks up a name. Each one remembers what it found, as
/// the same code mostly deals with the same kinds of objects.
pub struct Site {
    pub name: PropName,
    pub found: RefCell<Option<Found>>,
}

/// Follows the code from its entry points, so junk bytes that never run are
/// ignored.
pub fn decode(unit: &Unit, method: u32) -> Result<Decoded, String> {
    let body = unit.abc.bodies.get(&method).ok_or("a script function has no code")?;
    let bad = |e: rp_core::Error| e.0;
    let length = body.code.len();
    let mut at: HashMap<u32, u32> = HashMap::default();
    let (mut ops, mut offsets, mut switches) = (Vec::new(), Vec::new(), Vec::new());
    let mut work: Vec<u32> = body.exceptions.iter().map(|e| e.target).collect();
    // Taken from the end, so the start of the function becomes instruction 0.
    work.push(0);
    let mut jumps = Vec::new();
    let (mut file, mut lines) = (0, Vec::new());
    while let Some(start) = work.pop() {
        let mut r = Reader { data: &body.code, pos: start as usize };
        if at.contains_key(&start) {
            continue;
        }
        loop {
            let offset = r.pos as u32;
            if let Some(&target) = at.get(&offset) {
                ops.push(Raw { code: 0x10, a: target, b: 0, site: NONE });
                offsets.push(offset);
                break;
            }
            if r.pos >= length {
                // Running off the end returns nothing.
                at.insert(offset, ops.len() as u32);
                ops.push(Raw { code: 0x47, a: 0, b: 0, site: NONE });
                offsets.push(offset);
                break;
            }
            at.insert(offset, ops.len() as u32);
            let code = r.u8().map_err(bad)?;
            let mut op = Raw { code, a: 0, b: 0, site: NONE };
            match code {
                0x0C..=0x1A => {
                    let by = r.s24().map_err(bad)?;
                    op.a = (r.pos as i64 + by as i64).clamp(0, length as i64) as u32;
                    jumps.push(ops.len());
                    work.push(op.a);
                }
                0x1B => {
                    let mut targets = Vec::new();
                    let mut add = |by: i32| {
                        let target = (offset as i64 + by as i64).clamp(0, length as i64) as u32;
                        targets.push(target);
                        work.push(target);
                    };
                    add(r.s24().map_err(bad)?);
                    let count = r.u30().map_err(bad)?;
                    for _ in 0..=count {
                        add(r.s24().map_err(bad)?);
                    }
                    op.a = switches.len() as u32;
                    switches.push(targets);
                }
                0x24 => op.a = r.u8().map_err(bad)? as i8 as i32 as u32,
                0x25 => op.a = r.u30().map_err(bad)? as i16 as i32 as u32,
                0x65 => op.a = r.u8().map_err(bad)? as u32,
                0x04 | 0x05 | 0x06 | 0x08 | 0x2C..=0x2F | 0x31 | 0x40..=0x42 | 0x49 | 0x53
                | 0x55 | 0x56 | 0x58..=0x5A | 0x5D..=0x63 | 0x66..=0x68 | 0x6A | 0x6C..=0x6F
                | 0x80 | 0x86 | 0x92 | 0x94 | 0xB2 | 0xC2 | 0xC3 | 0xF0 | 0xF1 | 0xF2 => {
                    op.a = r.u30().map_err(bad)?;
                }
                0x32 | 0x43..=0x46 | 0x4A..=0x4F => {
                    op.a = r.u30().map_err(bad)?;
                    op.b = r.u30().map_err(bad)?;
                }
                0xEF => {
                    r.u8().map_err(bad)?;
                    r.u30().map_err(bad)?;
                    r.u8().map_err(bad)?;
                    r.u30().map_err(bad)?;
                }
                _ => {}
            }
            let (first, second) = match code {
                0x08 | 0x62 | 0x63 | 0x92 | 0x94 | 0xC2 | 0xC3 => (op.a, 0),
                0x32 => (op.a, op.b),
                0xD0..=0xD3 => (code as u32 - 0xD0, 0),
                0xD4..=0xD7 => (code as u32 - 0xD4, 0),
                _ => (0, 0),
            };
            if first.max(second) >= body.locals.max(1) {
                return Err("a script uses a local variable that does not exist".into());
            }
            match code {
                0xF0 => lines.push((offset, op.a)),
                0xF1 => file = op.a,
                _ => {}
            }
            // Labels and notes for debuggers do nothing.
            if matches!(code, 0x01 | 0x02 | 0x09 | 0xEF..=0xF3) {
                continue;
            }
            ops.push(op);
            offsets.push(offset);
            if matches!(code, 0x03 | 0x10 | 0x1B | 0x47 | 0x48) {
                break;
            }
        }
    }
    let mut sites = Vec::new();
    for op in &mut ops {
        let looks_up =
            matches!(op.code, 0x46 | 0x4A | 0x4C | 0x4F | 0x5D | 0x5E | 0x60 | 0x61 | 0x66 | 0x68);
        let name = unit.names.get(op.a as usize).filter(|_| looks_up);
        if let Some(name) = name.and_then(|n| n.fixed.clone()) {
            op.site = sites.len() as u32;
            sites.push(Site { name, found: RefCell::new(None) });
        }
    }
    lines.sort_unstable();
    let find = |offset: u32| at.get(&offset).copied().unwrap_or(0);
    for jump in jumps {
        ops[jump].a = find(ops[jump].a);
    }
    for target in switches.iter_mut().flatten() {
        *target = find(*target);
    }
    let targets: Vec<u32> = body.exceptions.iter().map(|e| find(e.target)).collect();
    // Room for `this`, the parameters and a list of the rest.
    let info = unit.abc.methods.get(method as usize);
    let own = info.map_or(1, |m| 2 + m.params.len());
    let locals = own.max(body.locals as usize);
    if locals >= NOWHERE as usize {
        return Err("a script function has too many variables".into());
    }
    let low = lower(unit, &ops, &switches, &targets, locals)?;
    for target in switches.iter_mut().flatten() {
        *target = low.places[*target as usize];
    }
    let exceptions: Vec<Exception> = body
        .exceptions
        .iter()
        .zip(targets)
        .map(|(e, target)| Exception { target: low.places[target as usize], ..e.clone() })
        .collect();
    let catch_traits = exceptions
        .iter()
        .map(|e| {
            let kind = TraitKind::Slot { id: 1, type_name: e.type_name, value: None, constant: false };
            vec![Trait { name: e.variable, kind, is_override: false }]
        })
        .collect();
    Ok(Decoded {
        ops: low.ops,
        plain: ops,
        offsets: low.from.iter().map(|raw| offsets[*raw as usize]).collect(),
        constants: low.constants,
        numbers: low.numbers,
        switches,
        exceptions,
        catch_traits,
        sites,
        locals,
        size: low.size,
        traits: body.traits.clone(),
        file,
        lines,
    })
}

/// Which register holds a value. The first ones are the function's local
/// variables, the ones after them hold its stack.
pub type Reg = u16;

/// Stands for a result that nothing uses.
pub const NOWHERE: Reg = Reg::MAX;

/// What runs. Flash's own instructions push and pop every value they touch.
/// These name their operands instead, so `a.x * b.y` takes three steps and no
/// copies of `a` and `b`.
#[derive(Clone, Copy)]
pub enum Op {
    Move { to: Reg, of: Reg },
    Load { to: Reg, constant: u32 },
    Add { to: Reg, a: Reg, b: Reg },
    Sub { to: Reg, a: Reg, b: Reg },
    Mul { to: Reg, a: Reg, b: Reg },
    Div { to: Reg, a: Reg, b: Reg },
    Rem { to: Reg, a: Reg, b: Reg },
    /// The same with a number from the script on the right.
    AddNumber { to: Reg, a: Reg, number: u32 },
    SubNumber { to: Reg, a: Reg, number: u32 },
    MulNumber { to: Reg, a: Reg, number: u32 },
    DivNumber { to: Reg, a: Reg, number: u32 },
    /// Adds to a whole number.
    Step { to: Reg, a: Reg, by: i32 },
    Bits { code: u8, to: Reg, a: Reg, b: Reg },
    Negate { to: Reg, a: Reg },
    Not { to: Reg, a: Reg },
    Compare { code: u8, to: Reg, a: Reg, b: Reg },
    Convert { to: Reg, a: Reg, kind: Known },
    Coerce { to: Reg, a: Reg, name: u32 },
    Jump { target: u32 },
    /// Jumps if the value counts as true, or as false.
    Test { a: Reg, wanted: bool, target: u32 },
    /// Compares and jumps.
    If { code: u8, a: Reg, b: Reg, target: u32 },
    IfNumber { code: u8, a: Reg, number: u16, target: u32 },
    Switch { a: Reg, table: u32 },
    Get { to: Reg, of: Reg, site: u32 },
    Set { of: Reg, value: Reg, site: u32, init: bool },
    /// `at` is where the operands belong if this turns out to be no list.
    Index { to: Reg, of: Reg, key: Reg, at: Reg, name: u32 },
    SetIndex { of: Reg, key: Reg, value: Reg, at: Reg, name: u32 },
    Slot { to: Reg, of: Reg, slot: u32 },
    SetSlot { of: Reg, value: Reg, slot: u32 },
    Lex { to: Reg, site: u32 },
    Find { to: Reg, site: u32, strict: bool },
    PushScope { of: Reg, with: bool },
    PopScope,
    ScopeAt { to: Reg, index: u32 },
    CallSite { to: Reg, this: Reg, args: Reg, count: u16, site: u32 },
    Call { to: Reg, of: Reg, this: Reg, args: Reg, count: u16 },
    New { to: Reg, of: Reg, args: Reg, count: u16 },
    NewSite { to: Reg, of: Reg, args: Reg, count: u16, site: u32 },
    Super { this: Reg, args: Reg, count: u16 },
    Return { of: Reg },
    ReturnNothing,
    Throw { of: Reg },
    /// An instruction that works on the stack, which ends at `top`.
    Plain { index: u32, top: Reg },
    /// Code that Flash would have refused.
    Broken,
}

impl Op {
    fn target(&mut self) -> Option<&mut u32> {
        match self {
            Op::Jump { target } | Op::Test { target, .. } | Op::If { target, .. } | Op::IfNumber { target, .. } => {
                Some(target)
            }
            _ => None,
        }
    }

    fn result(&mut self) -> Option<&mut Reg> {
        match self {
            Op::Move { to, .. }
            | Op::Load { to, .. }
            | Op::Add { to, .. }
            | Op::Sub { to, .. }
            | Op::Mul { to, .. }
            | Op::Div { to, .. }
            | Op::Rem { to, .. }
            | Op::AddNumber { to, .. }
            | Op::SubNumber { to, .. }
            | Op::MulNumber { to, .. }
            | Op::DivNumber { to, .. }
            | Op::Step { to, .. }
            | Op::Bits { to, .. }
            | Op::Negate { to, .. }
            | Op::Not { to, .. }
            | Op::Compare { to, .. }
            | Op::Convert { to, .. }
            | Op::Coerce { to, .. }
            | Op::Get { to, .. }
            | Op::Index { to, .. }
            | Op::Slot { to, .. }
            | Op::Lex { to, .. }
            | Op::Find { to, .. }
            | Op::ScopeAt { to, .. }
            | Op::CallSite { to, .. }
            | Op::Call { to, .. }
            | Op::New { to, .. }
            | Op::NewSite { to, .. } => Some(to),
            _ => None,
        }
    }
}

/// What is certain about a value before the code runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Known {
    Nothing,
    Int,
    Uint,
    Number,
    Bool,
    Str,
}

impl Known {
    fn of(value: &Value) -> Self {
        match value {
            Value::Int(_) => Known::Int,
            Value::Uint(_) => Known::Uint,
            Value::Number(_) => Known::Number,
            Value::Bool(_) => Known::Bool,
            Value::Str(_) => Known::Str,
            _ => Known::Nothing,
        }
    }

    fn is_number(self) -> bool {
        matches!(self, Known::Int | Known::Uint | Known::Number)
    }
}

/// An entry of the stack while the code is translated. Most were just copied
/// from a variable, and need no register of their own.
#[derive(Clone, Copy, PartialEq)]
enum Item {
    /// In the register that belongs to its place on the stack.
    Own(Known),
    Local(Reg),
    Constant(u32),
}

/// Turns instructions that use a stack into ones that use registers.
struct Lower<'a> {
    unit: &'a Unit,
    raw: &'a [Raw],
    ops: Vec<Op>,
    /// Which of the raw instructions each one came from.
    from: Vec<u32>,
    constants: Vec<Value>,
    numbers: Vec<f64>,
    stack: Vec<Item>,
    locals: Vec<Known>,
    deepest: usize,
    /// First instruction of the block being made.
    block: usize,
    at: u32,
}

/// Values an instruction takes from the stack and puts there, besides the
/// parts of its name.
fn effect(op: &Raw) -> (usize, usize) {
    let (a, b) = (op.a as usize, op.b as usize);
    match op.code {
        0x04 | 0x59 | 0x66 | 0x6A => (1, 1),
        0x05 | 0x61 | 0x68 | 0x6D => (2, 0),
        0x07 | 0x6F => (1, 0),
        0x1E | 0x1F | 0x23 | 0x87 | 0xB1 | 0xB3 | 0xB4 => (2, 1),
        0x2B => (2, 2),
        0x31 | 0x32 | 0x40 | 0x57 | 0x5A | 0x5D..=0x60 | 0x64 | 0x67 | 0x6E => (0, 1),
        0x35..=0x39 | 0x50..=0x52 | 0x58 | 0x6C | 0x70..=0x78 | 0x85 | 0x86 | 0x89 | 0x95 | 0x97 | 0xB2 | 0xC4 => (1, 1),
        0x3A..=0x3E => (2, 0),
        0x53 => (a.saturating_add(1), 1),
        0x43..=0x46 | 0x4A | 0x4C => (b.saturating_add(1), 1),
        0x4E | 0x4F => (b.saturating_add(1), 0),
        0x55 => (a.saturating_mul(2), 1),
        0x56 => (a, 1),
        _ => (0, 0),
    }
}

/// How many parts of its name an instruction finds on the stack.
fn name_parts(unit: &Unit, op: &Raw) -> usize {
    let named = matches!(
        op.code,
        0x04 | 0x05 | 0x45 | 0x46 | 0x4A | 0x4C | 0x4E | 0x4F | 0x59 | 0x5D | 0x5E | 0x5F | 0x61 | 0x66 | 0x68 | 0x6A
    );
    match unit.names.get(op.a as usize).filter(|n| named && n.fixed.is_none()) {
        Some(name) => name.name.is_none() as usize + name.ns.is_none() as usize,
        None => 0,
    }
}

impl Lower<'_> {
    fn slot(&self, depth: usize) -> Reg {
        (self.locals.len() + depth) as Reg
    }

    fn emit(&mut self, op: Op) {
        self.ops.push(op);
        self.from.push(self.at);
    }

    fn push(&mut self, item: Item) {
        self.stack.push(item);
        self.deepest = self.deepest.max(self.stack.len());
    }

    /// Makes room on the stack for a result.
    fn result(&mut self, known: Known) -> Reg {
        self.push(Item::Own(known));
        self.slot(self.stack.len() - 1)
    }

    fn known(&self, item: Item) -> Known {
        match item {
            Item::Own(known) => known,
            Item::Local(local) => self.locals[local as usize],
            Item::Constant(index) => Known::of(&self.constants[index as usize]),
        }
    }

    fn top(&self) -> Known {
        self.stack.last().map_or(Known::Nothing, |item| self.known(*item))
    }

    /// Takes the top of the stack, wherever it is.
    fn operand(&mut self) -> Reg {
        let item = self.stack.pop();
        let own = self.slot(self.stack.len());
        match item {
            Some(Item::Local(local)) => local,
            Some(Item::Constant(constant)) => {
                self.emit(Op::Load { to: own, constant });
                own
            }
            _ => own,
        }
    }

    /// The top of the stack if it is a number written in the script.
    fn number(&mut self) -> Option<u32> {
        let Some(Item::Constant(index)) = self.stack.last() else { return None };
        let number = match self.constants[*index as usize] {
            Value::Int(n) => n as f64,
            Value::Uint(n) => n as f64,
            Value::Number(n) => n,
            _ => return None,
        };
        self.stack.pop();
        Some(self.keep_number(number))
    }

    fn keep_number(&mut self, number: f64) -> u32 {
        let same = |n: &f64| n.to_bits() == number.to_bits();
        let index = self.numbers.iter().position(same).unwrap_or_else(|| {
            self.numbers.push(number);
            self.numbers.len() - 1
        });
        index as u32
    }

    fn constant(&mut self, value: Value) {
        self.constants.push(value);
        self.push(Item::Constant(self.constants.len() as u32 - 1));
    }

    /// Puts an entry of the stack into its own register.
    fn settle(&mut self, depth: usize) {
        let to = self.slot(depth);
        let item = self.stack[depth];
        match item {
            Item::Own(_) => return,
            Item::Local(of) => self.emit(Op::Move { to, of }),
            Item::Constant(constant) => self.emit(Op::Load { to, constant }),
        }
        self.stack[depth] = Item::Own(self.known(item));
    }

    fn settle_from(&mut self, depth: usize) {
        (depth..self.stack.len()).for_each(|at| self.settle(at));
    }

    /// Called before a variable changes, for copies of it on the stack.
    fn settle_copies(&mut self, local: Reg) {
        for depth in 0..self.stack.len() {
            if self.stack[depth] == Item::Local(local) {
                self.settle(depth);
            }
        }
    }

    /// Takes a list of values that end up next to each other.
    fn list(&mut self, count: usize) -> Reg {
        let start = self.stack.len() - count;
        self.settle_from(start);
        self.stack.truncate(start);
        self.slot(start)
    }

    fn store(&mut self, local: Reg) {
        let Some(item) = self.stack.pop() else { return };
        self.settle_copies(local);
        self.locals[local as usize] = self.known(item);
        match item {
            Item::Local(of) if of == local => {}
            Item::Local(of) => self.emit(Op::Move { to: local, of }),
            Item::Constant(constant) => self.emit(Op::Load { to: local, constant }),
            Item::Own(_) => {
                let of = self.slot(self.stack.len());
                if !self.redirect(of, local) {
                    self.emit(Op::Move { to: local, of });
                }
            }
        }
    }

    /// Lets the instruction that just made a value put it somewhere else.
    fn redirect(&mut self, from: Reg, to: Reg) -> bool {
        match self.ops[self.block..].last_mut().and_then(Op::result) {
            Some(result) if *result == from => {
                *result = to;
                true
            }
            _ => false,
        }
    }

    fn arithmetic(&mut self, code: u8) {
        let count = self.stack.len();
        let numbers = self.stack[count - 2..].iter().all(|item| self.known(*item).is_number());
        // Numbers can trade places in a product.
        if code == 0xA2
            && let [.., first @ Item::Constant(_), second] = &mut self.stack[..]
            && !matches!(second, Item::Constant(_) | Item::Own(_))
        {
            std::mem::swap(first, second);
        }
        let number = if code == 0xA4 { None } else { self.number() };
        let known = if code != 0xA0 || numbers { Known::Number } else { Known::Nothing };
        if let Some(number) = number {
            let a = self.operand();
            let to = self.result(known);
            self.emit(match code {
                0xA0 => Op::AddNumber { to, a, number },
                0xA1 => Op::SubNumber { to, a, number },
                0xA2 => Op::MulNumber { to, a, number },
                _ => Op::DivNumber { to, a, number },
            });
            return;
        }
        let (b, a) = (self.operand(), self.operand());
        let to = self.result(known);
        self.emit(match code {
            0xA0 => Op::Add { to, a, b },
            0xA1 => Op::Sub { to, a, b },
            0xA2 => Op::Mul { to, a, b },
            0xA3 => Op::Div { to, a, b },
            _ => Op::Rem { to, a, b },
        });
    }

    fn convert(&mut self, kind: Known) {
        if self.top() == kind {
            return;
        }
        if kind == Known::Number
            && let Some(Item::Constant(index)) = self.stack.last()
            && let Value::Int(n) = self.constants[*index as usize]
        {
            self.stack.pop();
            self.constant(Value::Number(n as f64));
            return;
        }
        let a = self.operand();
        let to = self.result(kind);
        self.emit(Op::Convert { to, a, kind });
    }

    /// `x + 1` on anything that can become a number. Written as `x - -1`, as
    /// that never joins text.
    fn step(&mut self, to: Option<Reg>, by: f64) {
        let number = self.keep_number(-by);
        let (to, a) = match to {
            Some(local) => {
                self.settle_copies(local);
                self.locals[local as usize] = Known::Number;
                (local, local)
            }
            None => {
                let a = self.operand();
                (self.result(Known::Number), a)
            }
        };
        self.emit(Op::SubNumber { to, a, number });
    }

    /// Translates one instruction. Says no if the stack is too short for it.
    fn translate(&mut self, index: usize) -> bool {
        let raw = self.raw;
        let op = &raw[index];
        let site = op.site;
        let least = match op.code {
            0x03 | 0x11 | 0x12 | 0x1B | 0x1C | 0x30 | 0x29 | 0x2A | 0x48 | 0x63 | 0xD4..=0xD7 => 1,
            0x73..=0x76 | 0x80..=0x84 | 0x88 | 0x90 | 0x91 | 0x93 | 0x96 | 0xC0 | 0xC1 => 1,
            0x0C..=0x0F | 0x13..=0x1A | 0xA0..=0xB0 | 0xC5..=0xC7 => 2,
            0x41 => (op.a as usize).saturating_add(2),
            0x42 | 0x49 => (op.a as usize).saturating_add(1),
            _ => effect(op).0.saturating_add(name_parts(self.unit, op)),
        };
        if self.stack.len() < least {
            return false;
        }
        let abc = &self.unit.abc;
        match op.code {
            0x03 => {
                let of = self.operand();
                self.emit(Op::Throw { of });
            }
            0x08 => {
                let local = op.a as Reg;
                self.settle_copies(local);
                self.constants.push(Value::Undefined);
                self.locals[local as usize] = Known::Nothing;
                self.emit(Op::Load { to: local, constant: self.constants.len() as u32 - 1 });
            }
            0x10 => {
                self.settle_from(0);
                self.emit(Op::Jump { target: op.a });
            }
            0x11 | 0x12 => {
                let a = self.operand();
                self.settle_from(0);
                self.emit(Op::Test { a, wanted: op.code == 0x11, target: op.a });
            }
            0x0C..=0x0F | 0x13..=0x1A => {
                let number = self.number();
                match number.map(u16::try_from) {
                    Some(Ok(number)) => {
                        let a = self.operand();
                        self.settle_from(0);
                        self.emit(Op::IfNumber { code: op.code, a, number, target: op.a });
                    }
                    other => {
                        if other.is_some() {
                            return false;
                        }
                        let (b, a) = (self.operand(), self.operand());
                        self.settle_from(0);
                        self.emit(Op::If { code: op.code, a, b, target: op.a });
                    }
                }
            }
            0x1B => {
                let a = self.operand();
                self.settle_from(0);
                self.emit(Op::Switch { a, table: op.a });
            }
            0xAB..=0xB0 => {
                let (b, a) = (self.operand(), self.operand());
                let to = self.result(Known::Bool);
                self.emit(Op::Compare { code: op.code, to, a, b });
            }
            0x1C | 0x30 => {
                let of = self.operand();
                self.emit(Op::PushScope { of, with: op.code == 0x1C });
            }
            0x1D => self.emit(Op::PopScope),
            0x20 => self.constant(Value::Null),
            0x21 => self.constant(Value::Undefined),
            0x24 | 0x25 => self.constant(Value::Int(op.a as i32)),
            0x26 | 0x27 => self.constant(Value::Bool(op.code == 0x26)),
            0x28 => self.constant(Value::Number(f64::NAN)),
            0x2C..=0x2F => {
                let at = op.a as usize;
                let value = match op.code {
                    0x2C => abc.strings.get(at).cloned().map(Value::Str),
                    0x2D => abc.ints.get(at).copied().map(Value::Int),
                    0x2E => abc.uints.get(at).copied().map(Value::Uint),
                    _ => abc.doubles.get(at).copied().map(Value::Number),
                };
                let Some(value) = value else { return false };
                self.constant(value);
            }
            0x29 => {
                if let Some(Item::Own(_)) = self.stack.pop() {
                    let of = self.slot(self.stack.len());
                    if matches!(self.ops[self.block..].last(), Some(Op::CallSite { .. } | Op::Call { .. })) {
                        self.redirect(of, NOWHERE);
                    }
                }
            }
            0x2A => match self.stack[self.stack.len() - 1] {
                Item::Own(known) => {
                    let of = self.slot(self.stack.len() - 1);
                    let to = self.result(known);
                    self.emit(Op::Move { to, of });
                }
                copy => self.push(copy),
            },
            0x62 => self.push(Item::Local(op.a as Reg)),
            0xD0..=0xD3 => self.push(Item::Local(op.code as Reg - 0xD0)),
            0x63 => self.store(op.a as Reg),
            0xD4..=0xD7 => self.store(op.code as Reg - 0xD4),
            0x41 => {
                let count = op.a as u16;
                let args = self.list(count as usize);
                let (this, of) = (self.operand(), self.operand());
                let to = self.result(Known::Nothing);
                self.emit(Op::Call { to, of, this, args, count });
            }
            0x42 | 0x4A if op.code == 0x42 || site != NONE => {
                let count = if op.code == 0x42 { op.a } else { op.b };
                let args = self.list(count as usize);
                let count = count as u16;
                let of = self.operand();
                let to = self.result(Known::Nothing);
                self.emit(match op.code {
                    0x42 => Op::New { to, of, args, count },
                    _ => Op::NewSite { to, of, args, count, site },
                });
            }
            0x49 => {
                let count = op.a as u16;
                let args = self.list(count as usize);
                let this = self.operand();
                self.emit(Op::Super { this, args, count });
            }
            0x46 | 0x4F if site != NONE => {
                let count = op.b as u16;
                let args = self.list(count as usize);
                let this = self.operand();
                let to = if op.code == 0x46 { self.result(Known::Nothing) } else { NOWHERE };
                self.emit(Op::CallSite { to, this, args, count, site });
            }
            0x47 => self.emit(Op::ReturnNothing),
            0x48 => {
                let of = self.operand();
                self.emit(Op::Return { of });
            }
            0x5D | 0x5E if site != NONE => {
                let to = self.result(Known::Nothing);
                self.emit(Op::Find { to, site, strict: op.code == 0x5D });
            }
            0x60 if site != NONE => {
                let to = self.result(Known::Nothing);
                self.emit(Op::Lex { to, site });
            }
            0x61 | 0x68 if site != NONE => {
                let (value, of) = (self.operand(), self.operand());
                self.emit(Op::Set { of, value, site, init: op.code == 0x68 });
            }
            0x61 if self.is_index(op.a) => {
                let (value, key, of) = (self.operand(), self.operand(), self.operand());
                let at = self.slot(self.stack.len());
                self.emit(Op::SetIndex { of, key, value, at, name: op.a });
            }
            0x66 if site != NONE => {
                let of = self.operand();
                let to = self.result(Known::Nothing);
                self.emit(Op::Get { to, of, site });
            }
            0x66 if self.is_index(op.a) => {
                let (key, of) = (self.operand(), self.operand());
                let to = self.result(Known::Nothing);
                self.emit(Op::Index { to, of, key, at: to, name: op.a });
                // The slow way needs room for both operands.
                self.deepest = self.deepest.max(self.stack.len() + 1);
            }
            0x65 => {
                let to = self.result(Known::Nothing);
                self.emit(Op::ScopeAt { to, index: op.a });
            }
            0x6C => {
                let of = self.operand();
                let to = self.result(Known::Nothing);
                self.emit(Op::Slot { to, of, slot: op.a.wrapping_sub(1) });
            }
            0x6D => {
                let (value, of) = (self.operand(), self.operand());
                self.emit(Op::SetSlot { of, value, slot: op.a.wrapping_sub(1) });
            }
            0x73 | 0x83 => self.convert(Known::Int),
            0x74 | 0x88 => self.convert(Known::Uint),
            0x75 | 0x84 => self.convert(Known::Number),
            0x76 | 0x81 => self.convert(Known::Bool),
            0x80 if op.a == 0 => {}
            0x80 => {
                let a = self.operand();
                let to = self.result(Known::Nothing);
                self.emit(Op::Coerce { to, a, name: op.a });
            }
            0x82 => {}
            0x85 if self.top() == Known::Str => {}
            0x90 => {
                let a = self.operand();
                let to = self.result(Known::Number);
                self.emit(Op::Negate { to, a });
            }
            0x91 => self.step(None, 1.0),
            0x93 => self.step(None, -1.0),
            0x92 => self.step(Some(op.a as Reg), 1.0),
            0x94 => self.step(Some(op.a as Reg), -1.0),
            0x96 => {
                let a = self.operand();
                let to = self.result(Known::Bool);
                self.emit(Op::Not { to, a });
            }
            0xA0..=0xA4 => self.arithmetic(op.code),
            0xA5..=0xAA | 0xC5..=0xC7 => {
                let (b, a) = (self.operand(), self.operand());
                let to = self.result(if op.code == 0xA7 { Known::Uint } else { Known::Int });
                self.emit(Op::Bits { code: op.code, to, a, b });
            }
            0xC0 | 0xC1 => {
                let a = self.operand();
                let to = self.result(Known::Int);
                self.emit(Op::Step { to, a, by: if op.code == 0xC0 { 1 } else { -1 } });
            }
            0xC2 | 0xC3 => {
                let local = op.a as Reg;
                self.settle_copies(local);
                self.locals[local as usize] = Known::Int;
                self.emit(Op::Step { to: local, a: local, by: if op.code == 0xC2 { 1 } else { -1 } });
            }
            _ => {
                if op.code == 0x32 {
                    for local in [op.a, op.b] {
                        self.settle_copies(local as Reg);
                        self.locals[local as usize] = Known::Nothing;
                    }
                }
                let top = self.slot(self.stack.len());
                self.list(least);
                self.emit(Op::Plain { index: index as u32, top });
                for _ in 0..effect(op).1 {
                    self.result(Known::Nothing);
                }
            }
        }
        true
    }

    /// Names such as `list[index]`, which come from the stack.
    fn is_index(&self, name: u32) -> bool {
        let name = self.unit.names.get(name as usize);
        name.is_some_and(|n| n.name.is_none() && n.ns.as_ref().is_some_and(|ns| ns.contains(&PUBLIC)))
    }
}

/// The code of a function with registers.
struct Lowered {
    ops: Vec<Op>,
    from: Vec<u32>,
    constants: Vec<Value>,
    numbers: Vec<f64>,
    /// Where each raw instruction went.
    places: Vec<u32>,
    size: usize,
}

/// `handlers` are instructions that errors jump to, with just the error on
/// the stack.
fn lower(
    unit: &Unit,
    raw: &[Raw],
    switches: &[Vec<u32>],
    handlers: &[u32],
    locals: usize,
) -> Result<Lowered, String> {
    // How much is on the stack at the start of each block.
    let mut depths: Vec<Option<usize>> = vec![None; raw.len()];
    let mut starts = vec![false; raw.len()];
    let mut start = |at: u32| {
        if let Some(start) = starts.get_mut(at as usize) {
            *start = true;
        }
    };
    for op in raw {
        match op.code {
            0x0C..=0x1A => start(op.a),
            0x1B => switches[op.a as usize].iter().for_each(|at| start(*at)),
            _ => {}
        }
    }
    for handler in handlers {
        start(*handler);
        if let Some(depth) = depths.get_mut(*handler as usize) {
            *depth = Some(1);
        }
    }
    let mut low = Lower {
        unit,
        raw,
        ops: Vec::with_capacity(raw.len()),
        from: Vec::with_capacity(raw.len()),
        constants: Vec::new(),
        numbers: Vec::new(),
        stack: Vec::new(),
        locals: vec![Known::Nothing; locals],
        deepest: 1,
        block: 0,
        at: 0,
    };
    let mut places = vec![NONE; raw.len()];
    // Whether the code can get to where we are.
    let mut live = true;
    for (index, op) in raw.iter().enumerate() {
        low.at = index as u32;
        if starts[index] {
            if live {
                low.settle_from(0);
                let depth = low.stack.len();
                if *depths[index].get_or_insert(depth) != depth {
                    low.emit(Op::Broken);
                }
            }
            live = depths[index].is_some();
            low.stack = vec![Item::Own(Known::Nothing); depths[index].unwrap_or(0)];
            low.locals.fill(Known::Nothing);
            low.block = low.ops.len();
        }
        if !live {
            continue;
        }
        places[index] = low.ops.len() as u32;
        if !low.translate(index) {
            low.emit(Op::Broken);
            live = false;
            continue;
        }
        if locals + low.deepest + 1 >= NOWHERE as usize {
            return Err("a script function is too large".into());
        }
        let mut agree = true;
        let mut reach = |at: u32| {
            if let Some(depth) = depths.get_mut(at as usize) {
                agree &= *depth.get_or_insert(low.stack.len()) == low.stack.len();
            }
        };
        match op.code {
            0x0C..=0x1A => reach(op.a),
            0x1B => switches[op.a as usize].iter().for_each(|at| reach(*at)),
            _ => {}
        }
        if !agree && let Some(last) = low.ops.last_mut() {
            *last = Op::Broken;
        }
        if matches!(op.code, 0x03 | 0x10 | 0x1B | 0x47 | 0x48) {
            live = false;
        }
        if matches!(op.code, 0x0C..=0x1A) {
            low.block = low.ops.len();
        }
    }
    let end = low.ops.len() as u32;
    low.emit(Op::Broken);
    for place in &mut places {
        if *place == NONE {
            *place = end;
        }
    }
    for target in low.ops.iter_mut().filter_map(Op::target) {
        *target = places.get(*target as usize).copied().unwrap_or(end);
    }
    let size = locals + low.deepest;
    Ok(Lowered { ops: low.ops, from: low.from, constants: low.constants, numbers: low.numbers, places, size })
}
