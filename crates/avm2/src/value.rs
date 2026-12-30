//! ActionScript values, strings and the property table used by dynamic objects.

use std::borrow::Borrow;
use std::fmt;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::ops::Deref;
use std::rc::Rc;

/// A map with a quick and simple hash. Scripts look names up all the time, and
/// a game that sets out to make its own lookups slow only hurts itself.
pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<QuickHasher>>;

#[derive(Default)]
pub struct QuickHasher(u64);

impl QuickHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
}

impl Hasher for QuickHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.add(n as u64);
    }

    fn write_u32(&mut self, n: u32) {
        self.add(n as u64);
    }

    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    fn finish(&self) -> u64 {
        // The map uses the lowest bits, which the multiplication mixes least.
        self.0 ^ (self.0 >> 32)
    }
}

/// Shared immutable text. Positions are in UTF-16 units, as scripts expect.
#[derive(Clone)]
pub struct Str(Rc<Text>);

struct Text {
    text: String,
    ascii: bool,
}

impl Str {
    pub fn new(text: &str) -> Self {
        Self::from(text.to_owned())
    }

    /// Length in UTF-16 units.
    pub fn units(&self) -> usize {
        if self.0.ascii { self.0.text.len() } else { self.0.text.encode_utf16().count() }
    }

    pub fn unit(&self, index: usize) -> Option<u16> {
        if self.0.ascii {
            self.0.text.as_bytes().get(index).map(|b| *b as u16)
        } else {
            self.0.text.encode_utf16().nth(index)
        }
    }

    pub fn slice(&self, from: usize, to: usize) -> Str {
        if from >= to {
            return Str::new("");
        }
        if self.0.ascii {
            let length = self.0.text.len();
            return Str::new(&self.0.text[from.min(length)..to.min(length)]);
        }
        let units: Vec<u16> = self.0.text.encode_utf16().skip(from).take(to - from).collect();
        Str::from(String::from_utf16_lossy(&units))
    }

    /// Converts a byte position into UTF-16 units.
    pub fn units_before(&self, byte: usize) -> usize {
        if self.0.ascii { byte } else { self.0.text[..byte].encode_utf16().count() }
    }

    /// Converts a UTF-16 position into a byte position on a character boundary.
    pub fn byte_at(&self, unit: usize) -> usize {
        if self.0.ascii {
            return unit.min(self.0.text.len());
        }
        let mut seen = 0;
        for (byte, c) in self.0.text.char_indices() {
            if seen >= unit {
                return byte;
            }
            seen += c.len_utf16();
        }
        self.0.text.len()
    }
}

impl From<String> for Str {
    fn from(text: String) -> Self {
        let ascii = text.is_ascii();
        Self(Rc::new(Text { text, ascii }))
    }
}

impl Deref for Str {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0.text
    }
}

impl PartialEq for Str {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || self.0.text == other.0.text
    }
}
impl Eq for Str {}

impl Hash for Str {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.text.hash(state);
    }
}

impl Borrow<str> for Str {
    fn borrow(&self) -> &str {
        &self.0.text
    }
}

impl fmt::Display for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.text)
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0.text, f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Obj(pub u32);

#[derive(Debug, Clone, Default)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Int(i32),
    Uint(u32),
    Number(f64),
    Str(Str),
    Object(Obj),
}

impl Value {
    pub fn str(text: &str) -> Self {
        Value::Str(Str::new(text))
    }

    pub fn is_nothing(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Value::Int(_) | Value::Uint(_) | Value::Number(_))
    }

    pub fn object(&self) -> Option<Obj> {
        if let Value::Object(object) = self { Some(*object) } else { None }
    }

    pub fn to_bool(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Uint(u) => *u != 0,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::Object(_) => true,
        }
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}
impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::Int(v)
    }
}
impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Value::Uint(v)
    }
}
impl From<usize> for Value {
    fn from(v: usize) -> Self {
        Value::Uint(v as u32)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Number(v)
    }
}
impl From<Str> for Value {
    fn from(v: Str) -> Self {
        Value::Str(v)
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::Str(Str::from(v))
    }
}
impl From<Obj> for Value {
    fn from(v: Obj) -> Self {
        Value::Object(v)
    }
}

/// ECMAScript ToInt32.
pub fn wrap_i32(n: f64) -> i32 {
    let truncated = n as i32;
    if truncated as f64 == n {
        return truncated;
    }
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
}

pub fn parse_number(text: &str) -> f64 {
    let text = text.trim_matches(is_space);
    if text.is_empty() {
        return 0.0;
    }
    let (sign, digits) = match text.as_bytes()[0] {
        b'-' => (-1.0, &text[1..]),
        b'+' => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return f64::NAN;
        }
        return sign * hex.chars().fold(0.0, |n, c| n * 16.0 + c.to_digit(16).unwrap_or(0) as f64);
    }
    if digits == "Infinity" {
        return sign * f64::INFINITY;
    }
    // Rust also accepts words such as "inf", so check the characters first.
    let valid = digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'));
    if !valid || digits.starts_with(['+', '-']) {
        return f64::NAN;
    }
    digits.parse::<f64>().map_or(f64::NAN, |n| sign * n)
}

pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{a0}' | '\u{feff}' | '\u{2028}' | '\u{2029}')
        || ('\u{2000}'..='\u{200b}').contains(&c)
        || matches!(c, '\u{1680}' | '\u{180e}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

pub fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return (n as i64).to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", n.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits = mantissa.replace('.', "");
    // Position of the decimal point relative to the first digit.
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let count = digits.len() as i32;
    if count <= point && point <= 21 {
        format!("{sign}{digits}{}", "0".repeat((point - count) as usize))
    } else if 0 < point && point <= 21 {
        let (whole, rest) = digits.split_at(point as usize);
        format!("{sign}{whole}.{rest}")
    } else if -6 < point && point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat(-point as usize))
    } else {
        let (first, rest) = digits.split_at(1);
        let dot = if rest.is_empty() { "" } else { "." };
        let plus = if point > 0 { "+" } else { "" };
        format!("{sign}{first}{dot}{rest}e{plus}{}", point - 1)
    }
}

/// Key of a dynamic property. Whole numbers written as text are the same key
/// as the number.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Index(u32),
    Str(Str),
    Object(Obj),
}

impl Key {
    pub fn from_text(text: &Str) -> Key {
        match parse_index(text) {
            Some(index) => Key::Index(index),
            None => Key::Str(text.clone()),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Key::Index(i) if *i <= i32::MAX as u32 => Value::Int(*i as i32),
            Key::Index(i) => Value::Uint(*i),
            Key::Str(s) => Value::Str(s.clone()),
            Key::Object(o) => Value::Object(*o),
        }
    }
}

pub fn parse_index(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 || (bytes[0] == b'0' && bytes.len() > 1) {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    text.parse().ok().filter(|i| *i != u32::MAX)
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub key: Key,
    pub value: Value,
    pub enumerable: bool,
}

/// Insertion ordered table. Deleted entries leave a gap so that a script can
/// delete properties while it loops over them.
#[derive(Debug, Clone, Default)]
pub struct Table {
    entries: Vec<Option<Entry>>,
    index: HashMap<Key, usize>,
}

impl Table {
    pub fn get(&self, key: &Key) -> Option<&Value> {
        let at = *self.index.get(key)?;
        self.entries[at].as_ref().map(|e| &e.value)
    }

    pub fn has(&self, key: &Key) -> bool {
        self.index.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn set(&mut self, key: Key, value: Value) {
        self.insert(key, value, true);
    }

    pub fn set_hidden(&mut self, key: Key, value: Value) {
        self.insert(key, value, false);
    }

    fn insert(&mut self, key: Key, value: Value, enumerable: bool) {
        if let Some(&at) = self.index.get(&key) {
            if let Some(entry) = &mut self.entries[at] {
                entry.value = value;
            }
            return;
        }
        if self.entries.len() > 32 && self.entries.len() > self.index.len() * 4 {
            self.compact();
        }
        self.index.insert(key.clone(), self.entries.len());
        self.entries.push(Some(Entry { key, value, enumerable }));
    }

    fn compact(&mut self) {
        self.entries.retain(Option::is_some);
        for (at, entry) in self.entries.iter().enumerate() {
            if let Some(entry) = entry {
                self.index.insert(entry.key.clone(), at);
            }
        }
    }

    pub fn remove(&mut self, key: &Key) -> bool {
        match self.index.remove(key) {
            Some(at) => {
                self.entries[at] = None;
                true
            }
            None => false,
        }
    }

    pub fn set_enumerable(&mut self, key: &Key, enumerable: bool) {
        if let Some(&at) = self.index.get(key)
            && let Some(entry) = &mut self.entries[at]
        {
            entry.enumerable = enumerable;
        }
    }

    pub fn is_enumerable(&self, key: &Key) -> bool {
        self.index
            .get(key)
            .is_some_and(|&at| self.entries[at].as_ref().is_some_and(|e| e.enumerable))
    }

    /// Next enumerable position after `at`, counting from 1. 0 means the end.
    pub fn next(&self, at: usize) -> usize {
        (at..self.entries.len())
            .find(|&i| self.entries[i].as_ref().is_some_and(|e| e.enumerable))
            .map_or(0, |i| i + 1)
    }

    pub fn entry(&self, at: usize) -> Option<&Entry> {
        self.entries.get(at.checked_sub(1)?)?.as_ref()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_like_flash() {
        for (n, text) in [
            (0.1, "0.1"),
            (-0.0, "0"),
            (1e21, "1e+21"),
            (123456789012345680000.0, "123456789012345680000"),
            (1.5e-7, "1.5e-7"),
            (0.000001, "0.000001"),
            (-12.75, "-12.75"),
        ] {
            assert_eq!(number_to_string(n), text);
        }
    }

    #[test]
    fn text_becomes_numbers() {
        assert_eq!(parse_number(" 12.5\n"), 12.5);
        assert_eq!(parse_number("0x1F"), 31.0);
        assert_eq!(parse_number(""), 0.0);
        assert!(parse_number("inf").is_nan());
        assert!(parse_number("12px").is_nan());
    }

    #[test]
    fn wraps_to_32_bits() {
        assert_eq!(wrap_i32(4294967295.0), -1);
        assert_eq!(wrap_i32(-2147483649.0), 2147483647);
        assert_eq!(wrap_i32(f64::NAN), 0);
    }

    #[test]
    fn deleting_while_looping_visits_everything() {
        let mut table = Table::default();
        (0..5).for_each(|i| table.set(Key::Index(i), Value::Int(i as i32)));
        let (mut at, mut seen) = (0, 0);
        loop {
            at = table.next(at);
            let Some(entry) = table.entry(at) else { break };
            let key = entry.key.clone();
            table.remove(&key);
            seen += 1;
        }
        assert_eq!((seen, table.len()), (5, 0));
    }
}
