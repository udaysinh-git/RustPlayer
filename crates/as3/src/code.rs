//! Puts the instructions of one function together.

use crate::abc::{Exception, number};

/// A place to jump to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Label(usize);

#[derive(Default)]
struct Place {
    at: Option<u32>,
    /// Values on the stack there.
    stack: Option<i32>,
}

#[derive(Default)]
pub struct Code {
    pub bytes: Vec<u8>,
    pub exceptions: Vec<Exception>,
    pub scopes: u32,
    pub most_scopes: u32,
    pub most_stack: i32,
    pub locals: u32,
    /// False after a jump, until something can get here another way.
    pub is_live: bool,
    stack: i32,
    labels: Vec<Place>,
    /// Where a distance goes, what it counts from, and the label it leads to.
    jumps: Vec<(usize, u32, Label)>,
}

impl Code {
    pub fn new(locals: u32) -> Self {
        Self { locals, is_live: true, ..Self::default() }
    }

    pub fn at(&self) -> u32 {
        self.bytes.len() as u32
    }

    /// Adds an instruction that changes the height of the stack by `change`.
    pub fn op(&mut self, code: u8, change: i32) {
        self.bytes.push(code);
        self.stack += change;
        self.most_stack = self.most_stack.max(self.stack);
    }

    pub fn op_with(&mut self, code: u8, operands: &[u32], change: i32) {
        self.op(code, change);
        operands.iter().for_each(|n| number(&mut self.bytes, *n));
    }

    pub fn push_byte(&mut self, value: i8) {
        self.op(0x24, 1);
        self.bytes.push(value as u8);
    }

    pub fn load(&mut self, local: u32) {
        match local {
            0..=3 => self.op(0xD0 + local as u8, 1),
            _ => self.op_with(0x62, &[local], 1),
        }
    }

    pub fn store(&mut self, local: u32) {
        match local {
            0..=3 => self.op(0xD4 + local as u8, -1),
            _ => self.op_with(0x63, &[local], -1),
        }
    }

    /// A new local variable for the compiler itself.
    pub fn local(&mut self) -> u32 {
        self.locals += 1;
        self.locals - 1
    }

    pub fn push_scope(&mut self) {
        self.add_scope(0x30);
    }

    /// Like `push_scope`, for objects that get new properties later.
    pub fn push_with(&mut self) {
        self.add_scope(0x1C);
    }

    fn add_scope(&mut self, code: u8) {
        self.op(code, -1);
        self.scopes += 1;
        self.most_scopes = self.most_scopes.max(self.scopes);
    }

    pub fn pop_scope(&mut self) {
        self.op(0x1D, 0);
        self.scopes = self.scopes.saturating_sub(1);
    }

    pub fn label(&mut self) -> Label {
        self.labels.push(Place::default());
        Label(self.labels.len() - 1)
    }

    /// Adds a jump. Conditional ones take `takes` values off the stack first.
    pub fn jump(&mut self, code: u8, label: Label, takes: i32) {
        self.op(code, -takes);
        self.labels[label.0].stack = Some(self.stack);
        self.jumps.push((self.bytes.len(), self.at() + 3, label));
        self.bytes.extend([0; 3]);
        if code == 0x10 {
            self.is_live = false;
        }
    }

    pub fn place(&mut self, label: Label) {
        let at = self.at();
        let place = &mut self.labels[label.0];
        place.at = Some(at);
        if let Some(stack) = place.stack {
            self.stack = stack;
            self.is_live = true;
        }
    }

    /// Places a label that later code jumps back to.
    pub fn place_loop(&mut self, label: Label) {
        self.place(label);
        self.op(0x09, 0);
        self.is_live = true;
    }

    /// Marks the start of code that runs after an error, which is on the stack.
    pub fn handler(&mut self) -> u32 {
        self.stack = 1;
        self.most_stack = self.most_stack.max(1);
        self.scopes = 0;
        self.is_live = true;
        self.at()
    }

    /// Ends the path here: a return or a throw.
    pub fn stop(&mut self, code: u8, takes: i32) {
        self.op(code, -takes);
        self.is_live = false;
    }

    pub fn finish(&mut self) {
        for (at, from, label) in std::mem::take(&mut self.jumps) {
            let to = self.labels[label.0].at.unwrap_or(from);
            let distance = (to as i32 - from as i32).to_le_bytes();
            self.bytes[at..at + 3].copy_from_slice(&distance[..3]);
        }
    }
}
