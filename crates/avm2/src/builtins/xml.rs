//! XML and XMLList, known as E4X. Elements live in an arena of their own, so
//! that parents and children can refer to each other.

use std::rc::Rc;

use super::{arg, escape_xml, int_arg, key, text_arg};
use crate::value::{Key, Obj, Str, Value};
use crate::vm::{AS3, Native, NativeFn, NsKind, PropName, Res, Throw, Vm};

/// Deepest nesting that is read.
const MAX_DEPTH: usize = 2000;

pub type Id = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Element,
    Text,
    Comment,
    Instruction,
    Attribute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QName {
    pub uri: Str,
    pub local: Str,
    pub prefix: Option<Str>,
}

/// Prefix and address. No prefix means it was never given one.
type Space = (Option<Str>, Str);

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub name: Option<QName>,
    pub text: Str,
    pub parent: Option<Id>,
    pub attributes: Vec<Id>,
    pub children: Vec<Id>,
    pub spaces: Vec<Space>,
}

/// The result of a lookup. Setting something in an empty one adds to `target`.
#[derive(Default)]
pub struct List {
    pub items: Vec<Id>,
    pub target: Option<(Id, PropName)>,
}

pub struct Arena {
    nodes: Vec<Option<Node>>,
    free: Vec<Id>,
    /// Address from `default xml namespace = ...`.
    pub default_space: Str,
    settings: [bool; 4],
    indent: i32,
}

const SETTINGS: [&str; 4] =
    ["ignoreComments", "ignoreProcessingInstructions", "ignoreWhitespace", "prettyPrinting"];

impl Default for Arena {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            default_space: Str::new(""),
            settings: [true; 4],
            indent: 2,
        }
    }
}

impl Arena {
    fn node(&self, id: Id) -> &Node {
        self.nodes[id as usize].as_ref().expect("live XML node")
    }

    fn node_mut(&mut self, id: Id) -> &mut Node {
        self.nodes[id as usize].as_mut().expect("live XML node")
    }

    fn add(&mut self, node: Node) -> Id {
        match self.free.pop() {
            Some(id) => {
                self.nodes[id as usize] = Some(node);
                id
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() as Id - 1
            }
        }
    }

    pub fn slots(&self) -> usize {
        self.nodes.len()
    }

    pub fn live(&self) -> usize {
        self.nodes.len() - self.free.len()
    }

    /// Marks everything connected to a node.
    pub fn mark(&self, id: Id, marked: &mut [bool]) {
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            if !std::mem::replace(&mut marked[id as usize], true) {
                let node = self.node(id);
                pending.extend(node.parent.iter().chain(&node.children).chain(&node.attributes));
            }
        }
    }

    pub fn sweep(&mut self, marked: &[bool]) {
        for (index, node) in self.nodes.iter_mut().enumerate() {
            if !marked[index] && node.take().is_some() {
                self.free.push(index as Id);
            }
        }
    }

    fn new_text(&mut self, kind: Kind, text: Str) -> Id {
        self.add(Node {
            kind,
            name: None,
            text,
            parent: None,
            attributes: Vec::new(),
            children: Vec::new(),
            spaces: Vec::new(),
        })
    }

    fn new_element(&mut self, name: QName) -> Id {
        let id = self.new_text(Kind::Element, Str::new(""));
        self.node_mut(id).name = Some(name);
        id
    }

    fn copy(&mut self, id: Id) -> Id {
        let old = self.node(id).clone();
        let new = self.add(Node { parent: None, ..old.clone() });
        let mut copies = |list: &[Id]| -> Vec<Id> {
            let copy = |child: &Id| {
                let child = self.copy(*child);
                self.node_mut(child).parent = Some(new);
                child
            };
            list.iter().map(copy).collect()
        };
        let (attributes, children) = (copies(&old.attributes), copies(&old.children));
        let node = self.node_mut(new);
        (node.attributes, node.children) = (attributes, children);
        new
    }

    /// Takes a node out of its parent.
    fn detach(&mut self, id: Id) {
        if let Some(parent) = self.node_mut(id).parent.take() {
            let parent = self.node_mut(parent);
            parent.children.retain(|c| *c != id);
            parent.attributes.retain(|c| *c != id);
        }
    }

    fn insert(&mut self, parent: Id, at: usize, child: Id) {
        self.detach(child);
        self.node_mut(child).parent = Some(parent);
        let children = &mut self.node_mut(parent).children;
        children.insert(at.min(children.len()), child);
    }

    fn clear(&mut self, id: Id) {
        for child in std::mem::take(&mut self.node_mut(id).children) {
            self.node_mut(child).parent = None;
        }
    }

    /// True if `id` is `other` or inside it.
    fn is_inside(&self, id: Id, other: Id) -> bool {
        std::iter::successors(Some(id), |id| self.node(*id).parent).any(|a| a == other)
    }

    fn depth(&self, id: Id) -> usize {
        std::iter::successors(Some(id), |id| self.node(*id).parent).count()
    }

    fn height(&self, id: Id) -> usize {
        let (mut height, mut pending) = (0, vec![(id, 1)]);
        while let Some((id, level)) = pending.pop() {
            height = height.max(level);
            pending.extend(self.node(id).children.iter().map(|c| (*c, level + 1)));
        }
        height
    }

    fn simple(&self, id: Id) -> bool {
        let node = self.node(id);
        match node.kind {
            Kind::Text | Kind::Attribute => true,
            Kind::Element => node.children.iter().all(|c| self.node(*c).kind != Kind::Element),
            _ => false,
        }
    }

    fn list_simple(&self, items: &[Id]) -> bool {
        match items {
            [] => true,
            [one] => self.simple(*one),
            many => many.iter().all(|i| self.node(*i).kind != Kind::Element),
        }
    }

    /// The text directly inside.
    fn plain(&self, id: Id) -> Str {
        let node = self.node(id);
        if node.kind != Kind::Element {
            return node.text.clone();
        }
        let texts = node.children.iter().map(|c| self.node(*c)).filter(|c| c.kind == Kind::Text);
        Str::from(texts.map(|t| &*t.text).collect::<String>())
    }

    /// Namespaces known at a node, innermost first.
    fn known_spaces(&self, id: Id) -> Vec<Space> {
        let mut found: Vec<Space> = Vec::new();
        for id in std::iter::successors(Some(id), |id| self.node(*id).parent) {
            for space in &self.node(id).spaces {
                if !found.iter().any(|f| f.0 == space.0) {
                    found.push(space.clone());
                }
            }
        }
        found
    }

    pub fn to_text(&self, id: Id) -> String {
        let mut out = String::new();
        let known = match self.node(id).parent {
            Some(parent) => self.known_spaces(parent),
            None => Vec::new(),
        };
        self.write(id, 0, &[], &known, &mut out);
        out
    }

    fn write(&self, id: Id, depth: usize, scope: &[Space], extra: &[Space], out: &mut String) {
        let pretty = self.settings[3] && self.indent >= 0;
        let indent = |out: &mut String, depth: usize| {
            if pretty {
                out.extend(std::iter::repeat_n(' ', depth * self.indent.min(100) as usize));
            }
        };
        let node = self.node(id);
        indent(out, depth);
        match node.kind {
            Kind::Text => {
                let text = if pretty { node.text.trim() } else { &node.text };
                out.push_str(&escape(text, false));
                return;
            }
            Kind::Attribute => return out.push_str(&escape(&node.text, true)),
            Kind::Comment => return out.push_str(&format!("<!--{}-->", &*node.text)),
            Kind::Instruction => {
                let name = node.name.as_ref().map_or("", |n| &n.local);
                let space = if node.text.is_empty() { "" } else { " " };
                return out.push_str(&format!("<?{name}{space}{}?>", &*node.text));
            }
            Kind::Element => {}
        }
        let mut declared: Vec<Space> = Vec::new();
        for space in node.spaces.iter().chain(extra) {
            if !scope.contains(space) && !declared.iter().any(|d| d.0 == space.0) {
                declared.push(space.clone());
            }
        }
        let empty = Str::new("");
        let mut name_of = |name: &QName, attribute: bool| -> String {
            let find = |declared: &[Space], prefix: &Option<Str>| {
                let mut all = declared.iter().chain(scope.iter().rev());
                all.find(|s| s.0.as_deref().unwrap_or("") == prefix.as_deref().unwrap_or(""))
                    .map(|s| s.1.clone())
            };
            let plain = Some(empty.clone());
            if name.uri.is_empty() {
                if !attribute && find(&declared, &plain).is_some_and(|uri| !uri.is_empty()) {
                    declared.retain(|d| d.0.as_deref().is_some_and(|p| !p.is_empty()));
                    declared.push((plain, empty.clone()));
                }
                return name.local.to_string();
            }
            let wanted = name.prefix.clone().filter(|p| !attribute || !p.is_empty());
            if &*name.uri == XML_SPACE {
                return format!("xml:{}", &*name.local);
            }
            let good = |declared: &[Space], prefix: &Option<Str>| {
                (!attribute || prefix.as_deref().is_some_and(|p| !p.is_empty()))
                    && find(declared, prefix).as_ref() == Some(&name.uri)
            };
            let mut prefix = wanted.clone();
            if !(wanted.is_some() && good(&declared, &wanted)) {
                let all = declared.iter().chain(scope.iter().rev());
                let other = all
                    .filter(|s| s.1 == name.uri && good(&declared, &s.0))
                    .map(|s| s.0.clone())
                    .next();
                prefix = match other {
                    Some(prefix) => prefix,
                    None => {
                        let taken = |p: &Str| declared.iter().any(|d| d.0.as_ref() == Some(p));
                        let new = match wanted.filter(|p| !taken(p)) {
                            Some(prefix) => prefix,
                            None if !attribute && !taken(&empty) => empty.clone(),
                            None => new_prefix(|p| declared.iter().chain(scope).any(|s| s.0.as_deref() == Some(p))),
                        };
                        declared.push((Some(new.clone()), name.uri.clone()));
                        Some(new)
                    }
                };
            }
            match prefix.filter(|p| !p.is_empty()) {
                Some(prefix) => format!("{}:{}", &*prefix, &*name.local),
                None => name.local.to_string(),
            }
        };
        let name = node.name.as_ref().map(|n| name_of(n, false)).unwrap_or_default();
        let mut attributes = String::new();
        for attribute in &node.attributes {
            let attribute = self.node(*attribute);
            if let Some(name) = &attribute.name {
                let name = name_of(name, true);
                attributes.push_str(&format!(" {name}=\"{}\"", escape(&attribute.text, true)));
            }
        }
        out.push('<');
        out.push_str(&name);
        out.push_str(&attributes);
        for (prefix, uri) in &declared {
            // Without a prefix there is no way to write it down.
            let Some(prefix) = prefix else { continue };
            let colon = if prefix.is_empty() { "" } else { ":" };
            out.push_str(&format!(" xmlns{colon}{}=\"{}\"", &**prefix, escape(uri, true)));
        }
        if node.children.is_empty() {
            return out.push_str("/>");
        }
        out.push('>');
        let mut scope = scope.to_vec();
        scope.extend(declared);
        let one_text = matches!(node.children[..], [c] if self.node(c).kind == Kind::Text);
        for child in &node.children {
            if pretty && !one_text {
                out.push('\n');
                self.write(*child, depth + 1, &scope, &[], out);
            } else {
                self.write(*child, 0, &scope, &[], out);
            }
        }
        if pretty && !one_text {
            out.push('\n');
            indent(out, depth);
        }
        out.push_str(&format!("</{name}>"));
    }

    fn same(&self, a: Id, b: Id) -> bool {
        let (x, y) = (self.node(a), self.node(b));
        let names = |n: &Node| n.name.as_ref().map(|n| (n.uri.clone(), n.local.clone()));
        if a == b {
            return true;
        }
        x.kind == y.kind
            && names(x) == names(y)
            && x.text == y.text
            && x.attributes.len() == y.attributes.len()
            && x.children.len() == y.children.len()
            && x.attributes.iter().all(|a| y.attributes.iter().any(|b| self.same(*a, *b)))
            && x.children.iter().zip(&y.children).all(|(a, b)| self.same(*a, *b))
    }
}

const XML_SPACE: &str = "http://www.w3.org/XML/1998/namespace";

fn new_prefix(taken: impl Fn(&str) -> bool) -> Str {
    for number in 0..26 * 26 {
        let letter = |n: u8| (b'a' + n) as char;
        let name = format!("a{}{}", letter((number / 26) as u8), letter((number % 26) as u8));
        if !taken(&name) {
            return Str::from(name);
        }
    }
    Str::new("ns")
}

fn escape(text: &str, attribute: bool) -> String {
    match escape_xml(text, attribute) {
        Value::Str(text) => text.to_string(),
        _ => String::new(),
    }
}

// ----- Reading -----

struct Parser<'a> {
    rest: &'a str,
    /// Open elements.
    open: Vec<(Id, String)>,
    top: Vec<Id>,
}

fn malformed(vm: &mut Vm) -> Throw {
    vm.type_error(1090, "XML parser failure: element is malformed.")
}

fn is_name(c: char) -> bool {
    !crate::value::is_space(c) && !matches!(c, '<' | '>' | '/' | '=' | '"' | '\'' | '&' | '?' | '!')
}

impl<'a> Parser<'a> {
    fn take_name(&mut self) -> &'a str {
        let end = self.rest.find(|c| !is_name(c)).unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        name
    }

    /// Takes everything up to a mark, and the mark itself.
    fn until(&mut self, mark: &str) -> Option<&'a str> {
        let (found, rest) = self.rest.split_once(mark)?;
        self.rest = rest;
        Some(found)
    }

    fn add(&mut self, vm: &mut Vm, id: Id) {
        match self.open.last() {
            Some((parent, _)) => {
                let parent = *parent;
                vm.xml.node_mut(id).parent = Some(parent);
                vm.xml.node_mut(parent).children.push(id);
            }
            None => self.top.push(id),
        }
    }

    fn text(&mut self, vm: &mut Vm, text: &str, trim: bool) {
        let is_space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
        let text = if trim && vm.xml.settings[2] { text.trim_matches(is_space) } else { text };
        if !text.is_empty() {
            let id = vm.xml.new_text(Kind::Text, Str::new(text));
            self.add(vm, id);
        }
    }

    fn run(&mut self, vm: &mut Vm) -> Res<()> {
        self.rest = self.rest.strip_prefix('\u{feff}').unwrap_or(self.rest);
        while !self.rest.is_empty() {
            if !self.rest.starts_with('<') {
                let end = self.rest.find('<').unwrap_or(self.rest.len());
                let (text, rest) = self.rest.split_at(end);
                self.rest = rest;
                self.text(vm, &unescape(text), true);
            } else if let Some(rest) = self.rest.strip_prefix("<![CDATA[") {
                self.rest = rest;
                let Some(text) = self.until("]]>") else {
                    return Err(vm.type_error(1091, "XML parser failure: Unterminated CDATA section."));
                };
                self.text(vm, text, false);
            } else if let Some(rest) = self.rest.strip_prefix("<!--") {
                self.rest = rest;
                let Some(text) = self.until("-->") else {
                    return Err(vm.type_error(1094, "XML parser failure: Unterminated comment."));
                };
                if !vm.xml.settings[0] {
                    let id = vm.xml.new_text(Kind::Comment, Str::new(text));
                    self.add(vm, id);
                }
            } else if let Some(rest) = self.rest.strip_prefix("<?") {
                self.rest = rest;
                let is_declaration = rest.starts_with("xml ");
                let Some(text) = self.until("?>") else {
                    let (id, what) = if is_declaration {
                        (1092, "XML declaration")
                    } else {
                        (1097, "processing instruction")
                    };
                    let message = format!("XML parser failure: Unterminated {what}.");
                    return Err(vm.type_error(id, &message));
                };
                if !is_declaration && !vm.xml.settings[1] {
                    let (name, text) = text.split_once(' ').unwrap_or((text, ""));
                    let id = vm.xml.new_text(Kind::Instruction, Str::new(text));
                    let name = QName { uri: Str::new(""), local: Str::new(name), prefix: None };
                    vm.xml.node_mut(id).name = Some(name);
                    self.add(vm, id);
                }
            } else if self.rest.starts_with("<!") {
                self.doctype(vm)?;
            } else if let Some(rest) = self.rest.strip_prefix("</") {
                self.rest = rest;
                let name = self.until(">").map(|n| n.trim().to_owned());
                let Some(name) = name else { return Err(malformed(vm)) };
                match self.open.last() {
                    Some((_, open)) if *open == name => {
                        self.open.pop();
                    }
                    Some((_, open)) => return Err(unterminated(vm, open)),
                    None => {
                        let message = "The markup in the document following the root element must be well-formed.";
                        return Err(vm.type_error(1088, message));
                    }
                }
            } else {
                self.rest = &self.rest[1..];
                self.element(vm)?;
            }
        }
        match self.open.last() {
            Some((_, open)) => Err(unterminated(vm, open)),
            None => Ok(()),
        }
    }

    fn doctype(&mut self, vm: &mut Vm) -> Res<()> {
        let mut depth = 0;
        for (at, c) in self.rest.char_indices() {
            match c {
                '<' | '[' => depth += 1,
                ']' => depth -= 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        self.rest = &self.rest[at + 1..];
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err(vm.type_error(1093, "XML parser failure: Unterminated DOCTYPE declaration."))
    }

    fn element(&mut self, vm: &mut Vm) -> Res<()> {
        let tag = self.take_name().to_owned();
        if tag.is_empty() || self.open.len() >= MAX_DEPTH {
            return Err(malformed(vm));
        }
        let mut attributes: Vec<(&str, String)> = Vec::new();
        let mut spaces: Vec<Space> = Vec::new();
        let closed = loop {
            let before = self.rest;
            self.rest = self.rest.trim_start();
            if let Some(rest) = self.rest.strip_prefix("/>") {
                self.rest = rest;
                break true;
            }
            if let Some(rest) = self.rest.strip_prefix('>') {
                self.rest = rest;
                break false;
            }
            let name = self.take_name();
            let rest = self.rest.trim_start().strip_prefix('=').map(str::trim_start);
            let quote = rest.and_then(|r| r.chars().next()).filter(|c| matches!(c, '"' | '\''));
            let (Some(rest), Some(quote)) = (rest, quote) else { return Err(malformed(vm)) };
            if name.is_empty() || before.len() == before.trim_start().len() {
                return Err(malformed(vm));
            }
            self.rest = &rest[1..];
            let Some(value) = self.until(quote.encode_utf8(&mut [0; 4])) else {
                return Err(vm.type_error(1095, "XML parser failure: Unterminated attribute."));
            };
            let value = unescape(value);
            if name == "xmlns" {
                spaces.push((Some(Str::new("")), Str::from(value)));
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                spaces.push((Some(Str::new(prefix)), Str::from(value)));
            } else {
                if attributes.iter().any(|(n, _)| *n == name) {
                    let message =
                        format!("Attribute \"{name}\" was already specified for element \"{tag}\".");
                    return Err(vm.type_error(1104, &message));
                }
                attributes.push((name, value));
            }
        };
        let id = vm.xml.new_element(QName { uri: Str::new(""), local: Str::new(""), prefix: None });
        vm.xml.node_mut(id).spaces = spaces;
        self.add(vm, id);
        let known = vm.xml.known_spaces(id);
        let name = resolve(vm, &known, &tag, &tag, false)?;
        vm.xml.node_mut(id).name = Some(name);
        for (name, value) in attributes {
            let name = resolve(vm, &known, name, &tag, true)?;
            let attribute = vm.xml.new_text(Kind::Attribute, Str::from(value));
            let node = vm.xml.node_mut(attribute);
            (node.name, node.parent) = (Some(name), Some(id));
            vm.xml.node_mut(id).attributes.push(attribute);
        }
        if !closed {
            self.open.push((id, tag));
        }
        Ok(())
    }
}

fn unterminated(vm: &mut Vm, tag: &str) -> Throw {
    let message =
        format!("The element type \"{tag}\" must be terminated by the matching end-tag \"</{tag}>\".");
    vm.type_error(1085, &message)
}

fn resolve(vm: &mut Vm, known: &[Space], name: &str, tag: &str, attribute: bool) -> Res<QName> {
    let find = |prefix: &str| {
        known.iter().find(|s| s.0.as_deref() == Some(prefix)).map(|s| s.1.clone())
    };
    let Some((prefix, local)) = name.split_once(':') else {
        let uri = if attribute {
            Str::new("")
        } else {
            find("").unwrap_or_else(|| vm.xml.default_space.clone())
        };
        return Ok(QName { uri, local: Str::new(name), prefix: None });
    };
    let uri = if prefix == "xml" { Some(Str::new(XML_SPACE)) } else { find(prefix) };
    match uri {
        Some(uri) => Ok(QName { uri, local: Str::new(local), prefix: Some(Str::new(prefix)) }),
        None => {
            let what = if attribute { "attribute" } else { "element" };
            let whole = if attribute { name } else { tag };
            let message = format!("The prefix \"{prefix}\" for {what} \"{whole}\" is not bound.");
            Err(vm.type_error(1083, &message))
        }
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').filter(|end| *end < 12).map(|end| &rest[1..end]);
        let c = entity.and_then(|name| match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (c, entity) {
            (Some(c), Some(name)) => {
                out.push(c);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn parse(vm: &mut Vm, text: &str) -> Res<Vec<Id>> {
    let mut parser = Parser { rest: text, open: Vec::new(), top: Vec::new() };
    parser.run(vm)?;
    Ok(parser.top)
}

/// Same as `XML(text)`.
pub fn from_text(vm: &mut Vm, text: String) -> Res<Value> {
    xml_from(vm, &[Value::from(text)], false)
}

pub fn is_xml_name(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let value = arg(args, 0);
    if value.is_nothing() {
        return Ok(false.into());
    }
    let name = vm.to_str(&value)?;
    Ok(good_name(&name).into())
}

// ----- Values -----

/// What a value means to XML.
enum Target {
    One(Id),
    Many(Obj),
}

fn target(vm: &Vm, value: &Value) -> Option<Target> {
    let object = value.object()?;
    match &vm.get(object).native {
        Native::Xml(id) => Some(Target::One(*id)),
        Native::XmlList(_) => Some(Target::Many(object)),
        _ => None,
    }
}

pub fn is_xml(vm: &Vm, value: &Value) -> bool {
    matches!(value, Value::Object(o) if matches!(vm.get(*o).native, Native::Xml(_) | Native::XmlList(_)))
}

fn items(vm: &Vm, value: &Value) -> Option<Vec<Id>> {
    match &vm.get(value.object()?).native {
        Native::Xml(id) => Some(vec![*id]),
        Native::XmlList(list) => Some(list.items.clone()),
        _ => None,
    }
}

pub fn wrap(vm: &mut Vm, id: Id) -> Value {
    Value::Object(vm.alloc_with(vm.native_class("XML"), Native::Xml(id)))
}

fn wrap_list(vm: &mut Vm, items: Vec<Id>, target: Option<(Id, PropName)>) -> Value {
    let list = Native::XmlList(Box::new(List { items, target }));
    Value::Object(vm.alloc_with(vm.native_class("XMLList"), list))
}

pub fn to_text(vm: &Vm, value: &Value) -> Option<Str> {
    let items = items(vm, value)?;
    if vm.xml.list_simple(&items) {
        let is_text = |i: &&Id| {
            !matches!(vm.xml.node(**i).kind, Kind::Comment | Kind::Instruction)
        };
        let texts = items.iter().filter(is_text).map(|i| vm.xml.plain(*i));
        return Some(match &items[..] {
            [one] => vm.xml.plain(*one),
            _ => Str::from(texts.map(|t| t.to_string()).collect::<String>()),
        });
    }
    to_markup(vm, value).map(Str::from)
}

pub fn to_markup(vm: &Vm, value: &Value) -> Option<String> {
    let lines: Vec<String> = items(vm, value)?.iter().map(|i| vm.xml.to_text(*i)).collect();
    Some(lines.join("\n"))
}

/// Turns a value given to a method like `child` into a name.
fn to_name(vm: &mut Vm, value: &Value) -> Res<PropName> {
    if let Value::Object(o) = value
        && let Native::QName(uri, local) = &vm.get(*o).native
    {
        let (uri, local) = (uri.clone(), local.clone());
        let ns: Rc<[_]> = match uri {
            Some(uri) => Rc::new([vm.namespace(NsKind::Public, &uri)]),
            None => Rc::new([]),
        };
        let mut name = PropName::new(ns, Key::Str(local.clone()));
        name.any = &*local == "*";
        name.attribute = matches!(vm.get(*o).slots.first(), Some(Value::Bool(true)));
        return Ok(name);
    }
    let found = vm.to_key(value)?;
    let mut name = dress(&PropName::new(Rc::new([crate::vm::PUBLIC]), found));
    if name.any {
        name.ns = Rc::new([]);
    }
    Ok(name)
}

/// Understands `*` and `@name` in names made while running.
fn dress(name: &PropName) -> PropName {
    let rest = match &name.key {
        Key::Str(text) => text.strip_prefix('@').map(Str::new),
        _ => None,
    };
    let is_attribute = name.attribute || rest.is_some();
    let mut new = PropName::new(name.ns.clone(), rest.map_or(name.key.clone(), Key::Str));
    new.attribute = is_attribute;
    new.any = name.any || matches!(&new.key, Key::Str(s) if &**s == "*");
    new
}

fn matches(vm: &Vm, node: &Node, name: &PropName) -> bool {
    if name.attribute != (node.kind == Kind::Attribute) {
        return false;
    }
    // Attributes are rarely in a namespace, so a plain name always finds them.
    let any_space = name.ns.is_empty()
        || (name.attribute
            && (name.ns.len() > 1 || *name.ns == [AS3])
            && node.name.as_ref().is_some_and(|n| n.uri.is_empty()));
    let Some(own) = &node.name else { return name.any && any_space_or_plain(vm, name) };
    if node.kind != Kind::Element && node.kind != Kind::Attribute {
        return name.any && any_space_or_plain(vm, name);
    }
    if !name.any && !matches!(&name.key, Key::Str(s) if *s == own.local) {
        return false;
    }
    any_space
        || (name.any && any_space_or_plain(vm, name))
        || name.ns.iter().any(|ns| {
            let (kind, uri) = &vm.ns_names[ns.0 as usize];
            *kind == NsKind::Public
                && (*uri == own.uri
                    || (uri.is_empty() && !name.attribute && own.uri == vm.xml.default_space))
        })
}

/// `*` on its own also stands for every namespace. `ns::*` does not.
fn any_space_or_plain(vm: &Vm, name: &PropName) -> bool {
    let plain = |ns: &crate::vm::Ns| vm.ns_names[ns.0 as usize].1.is_empty();
    name.ns.is_empty() || (name.ns.len() > 1 && name.ns.iter().any(plain))
}

fn find(vm: &Vm, id: Id, name: &PropName) -> Vec<Id> {
    let node = vm.xml.node(id);
    let list = if name.attribute { &node.attributes } else { &node.children };
    list.iter().copied().filter(|c| matches(vm, vm.xml.node(*c), name)).collect()
}

fn find_deep(vm: &Vm, id: Id, name: &PropName, out: &mut Vec<Id>) {
    let node = vm.xml.node(id);
    if name.attribute {
        out.extend(node.attributes.iter().filter(|a| matches(vm, vm.xml.node(**a), name)));
    }
    for child in &node.children {
        if matches(vm, vm.xml.node(*child), name) {
            out.push(*child);
        }
        find_deep(vm, *child, name, out);
    }
}

pub fn descendants(vm: &mut Vm, value: &Value, name: PropName) -> Option<Value> {
    let name = dress(&name);
    let mut out = Vec::new();
    for item in items(vm, value)? {
        find_deep(vm, item, &name, &mut out);
    }
    Some(wrap_list(vm, out, None))
}

/// Reads a property. `None` means that the name can only be a method.
pub fn get(vm: &mut Vm, value: &Value, name: &PropName) -> Option<Value> {
    if *name.ns == [AS3] && !name.attribute {
        return None;
    }
    let target = target(vm, value)?;
    if let Key::Index(index) = name.key {
        return Some(item(vm, value, index as usize));
    }
    let name = dress(name);
    Some(match target {
        Target::One(id) => {
            let found = find(vm, id, &name);
            wrap_list(vm, found, Some((id, name)))
        }
        Target::Many(_) => {
            let list = items(vm, value)?;
            let found = list.iter().flat_map(|i| find(vm, *i, &name)).collect();
            let target = if let [one] = list[..] { Some((one, name)) } else { None };
            wrap_list(vm, found, target)
        }
    })
}

pub fn has(vm: &Vm, value: &Value, name: &PropName) -> bool {
    let name = dress(name);
    let Some(list) = items(vm, value) else { return false };
    match name.key {
        Key::Index(index) => (index as usize) < list.len(),
        _ => list.iter().any(|i| !find(vm, *i, &name).is_empty()),
    }
}

/// Copies what an assignment puts in: nodes, or text.
fn incoming(vm: &mut Vm, value: &Value) -> Res<Vec<Id>> {
    if let Some(list) = items(vm, value) {
        let mut out = Vec::new();
        for item in list {
            let plain = vm.xml.node(item).kind == Kind::Attribute;
            out.push(if plain {
                let text = vm.xml.node(item).text.clone();
                vm.xml.new_text(Kind::Text, text)
            } else {
                vm.xml.copy(item)
            });
        }
        return Ok(out);
    }
    let text = vm.to_str(value)?;
    Ok(vec![vm.xml.new_text(Kind::Text, text)])
}

/// The name for a new element or attribute.
fn new_name(vm: &Vm, name: &PropName) -> QName {
    let own = name.ns.iter().map(|ns| &vm.ns_names[ns.0 as usize]);
    let mut public = own.filter(|n| n.0 == NsKind::Public).map(|n| n.1.clone());
    let uri = match name.ns.len() {
        1 => public.next().unwrap_or_else(|| Str::new("")),
        _ => Str::new(""),
    };
    let uri = if uri.is_empty() && !name.attribute { vm.xml.default_space.clone() } else { uri };
    QName { uri, local: name.text(), prefix: None }
}

/// True if a value replaces the contents of an element, not the element.
fn is_plain(vm: &Vm, value: &Value) -> bool {
    match items(vm, value) {
        None => true,
        Some(list) => match list[..] {
            [one] => matches!(vm.xml.node(one).kind, Kind::Text | Kind::Attribute),
            _ => false,
        },
    }
}

fn set_text(vm: &mut Vm, id: Id, text: Str) {
    if vm.xml.node(id).kind != Kind::Element {
        vm.xml.node_mut(id).text = text;
        return;
    }
    vm.xml.clear(id);
    if !text.is_empty() {
        let child = vm.xml.new_text(Kind::Text, text);
        vm.xml.insert(id, 0, child);
    }
}

fn set_child(vm: &mut Vm, id: Id, name: &PropName, value: &Value) -> Res<()> {
    if vm.xml.node(id).kind != Kind::Element {
        return Ok(());
    }
    let found = find(vm, id, name);
    if name.attribute {
        let text = match items(vm, value) {
            Some(list) if list.len() > 1 => {
                let texts: Vec<String> = list.iter().map(|i| vm.xml.plain(*i).to_string()).collect();
                Str::from(texts.join(" "))
            }
            _ => vm.to_str(value)?,
        };
        if let Some((first, others)) = found.split_first() {
            vm.xml.node_mut(*first).text = text;
            others.iter().for_each(|o| vm.xml.detach(*o));
        } else {
            let name = new_name(vm, name);
            let attribute = vm.xml.new_text(Kind::Attribute, text);
            let node = vm.xml.node_mut(attribute);
            (node.name, node.parent) = (Some(name), Some(id));
            vm.xml.node_mut(id).attributes.push(attribute);
        }
        return Ok(());
    }
    if is_plain(vm, value) && !name.any {
        let text = vm.to_str(value)?;
        let first = match found.first() {
            Some(first) => *first,
            None => {
                let name = new_name(vm, name);
                let new = vm.xml.new_element(name);
                vm.xml.insert(id, usize::MAX, new);
                new
            }
        };
        found.iter().skip(1).for_each(|o| vm.xml.detach(*o));
        set_text(vm, first, text);
        return Ok(());
    }
    let new = incoming(vm, value)?;
    check_depth(vm, id, &new)?;
    let place = found.first().and_then(|f| vm.xml.node(id).children.iter().position(|c| c == f));
    found.iter().for_each(|o| vm.xml.detach(*o));
    let place = place.unwrap_or(vm.xml.node(id).children.len());
    for (offset, child) in new.into_iter().enumerate() {
        vm.xml.insert(id, place + offset, child);
    }
    Ok(())
}

fn check_loop(vm: &mut Vm, id: Id, value: &Value) -> Res<()> {
    let new = items(vm, value).unwrap_or_default();
    for item in &new {
        if vm.xml.is_inside(id, *item) && vm.xml.node(*item).kind == Kind::Element {
            return Err(vm.type_error(1118, "Illegal cyclical loop between nodes."));
        }
    }
    check_depth(vm, id, &new)
}

/// Many functions here call themselves for every level, so limit the levels.
fn check_depth(vm: &mut Vm, id: Id, new: &[Id]) -> Res<()> {
    let height = new.iter().map(|n| vm.xml.height(*n)).max().unwrap_or(0);
    if height + vm.xml.depth(id) > MAX_DEPTH {
        return Err(malformed(vm));
    }
    Ok(())
}

pub fn set(vm: &mut Vm, value: &Value, name: &PropName, new: &Value) -> Res<()> {
    let name = dress(name);
    match target(vm, value) {
        Some(Target::One(id)) => {
            if matches!(name.key, Key::Index(_)) {
                return Err(vm.type_error(1087, "Assignment to indexed XML is not allowed."));
            }
            set_child(vm, id, &name, new)
        }
        Some(Target::Many(object)) => set_in_list(vm, object, &name, new),
        None => Ok(()),
    }
}

fn list_of(vm: &mut Vm, object: Obj) -> Option<&mut List> {
    match &mut vm.get_mut(object).native {
        Native::XmlList(list) => Some(list),
        _ => None,
    }
}

fn set_in_list(vm: &mut Vm, object: Obj, name: &PropName, new: &Value) -> Res<()> {
    let Some(list) = list_of(vm, object) else { return Ok(()) };
    let (items, target) = (list.items.clone(), list.target.clone());
    let Key::Index(index) = name.key else {
        let one = match (&items[..], target) {
            ([one], _) => *one,
            ([], Some((parent, wanted))) if !wanted.any && !wanted.attribute => {
                let wanted = new_name(vm, &wanted);
                let made = vm.xml.new_element(wanted);
                vm.xml.insert(parent, usize::MAX, made);
                list_of(vm, object).into_iter().for_each(|l| l.items.push(made));
                made
            }
            _ => {
                let message = "Assignment to lists with more than one item is not supported.";
                return Err(vm.type_error(1089, message));
            }
        };
        return set_child(vm, one, name, new);
    };
    let old = match items.get(index as usize) {
        Some(old) => *old,
        // A list that belongs nowhere, like the result of a filter, holds the
        // values themselves.
        None if target.is_none() && is_xml(vm, new) => {
            let new = self::items(vm, new).unwrap_or_default();
            if let Some(list) = list_of(vm, object) {
                list.items.extend(new);
            }
            return Ok(());
        }
        None => {
            // One past the end: add something new after the last item.
            let made = match &target {
                Some((_, wanted)) if wanted.attribute => {
                    if let Some((parent, wanted)) = target.clone() {
                        set_child(vm, parent, &wanted, new)?;
                    }
                    return Ok(());
                }
                Some((_, wanted)) if !wanted.any => {
                    let wanted = new_name(vm, wanted);
                    vm.xml.new_element(wanted)
                }
                _ => vm.xml.new_text(Kind::Text, Str::new("")),
            };
            let last = items.last().copied();
            let parent = target.map(|t| t.0).or(last.and_then(|l| vm.xml.node(l).parent));
            if let Some(parent) = parent {
                let after = last
                    .and_then(|l| vm.xml.node(parent).children.iter().position(|c| *c == l))
                    .map_or(usize::MAX, |at| at + 1);
                vm.xml.insert(parent, after, made);
            }
            list_of(vm, object).into_iter().for_each(|l| l.items.push(made));
            made
        }
    };
    if is_plain(vm, new) {
        let text = vm.to_str(new)?;
        set_text(vm, old, text);
        return Ok(());
    }
    let fresh = match vm.xml.node(old).parent {
        Some(_) => incoming(vm, new)?,
        None => self::items(vm, new).unwrap_or_default(),
    };
    if let Some(parent) = vm.xml.node(old).parent
        && let Some(at) = vm.xml.node(parent).children.iter().position(|c| *c == old)
    {
        check_depth(vm, parent, &fresh)?;
        vm.xml.detach(old);
        for (offset, child) in fresh.iter().enumerate() {
            vm.xml.insert(parent, at + offset, *child);
        }
    }
    if let Some(list) = list_of(vm, object)
        && let Some(at) = list.items.iter().position(|i| *i == old)
    {
        list.items.splice(at..=at, fresh);
    }
    Ok(())
}

pub fn delete(vm: &mut Vm, value: &Value, name: &PropName) -> Res<bool> {
    let name = dress(name);
    let Some(list) = items(vm, value) else { return Ok(false) };
    if let Key::Index(index) = name.key {
        let Some(Target::Many(object)) = target(vm, value) else {
            return Err(vm.type_error(1087, "Assignment to indexed XML is not allowed."));
        };
        if let Some(item) = list.get(index as usize) {
            vm.xml.detach(*item);
            list_of(vm, object).into_iter().for_each(|l| {
                l.items.remove(index as usize);
            });
        }
        return Ok(true);
    }
    if list.len() != 1 && matches!(target(vm, value), Some(Target::Many(_))) {
        let message = format!("Cannot delete property {} on XMLList.", name.text());
        return Err(vm.type_error(1119, &message));
    }
    for item in list {
        for found in find(vm, item, &name) {
            vm.xml.detach(found);
        }
    }
    Ok(true)
}

pub fn length(vm: &Vm, value: &Value) -> usize {
    match value.object().map(|o| &vm.get(o).native) {
        Some(Native::Xml(_)) => 1,
        Some(Native::XmlList(list)) => list.items.len(),
        _ => 0,
    }
}

pub fn item(vm: &mut Vm, value: &Value, index: usize) -> Value {
    let id = match value.object().map(|o| &vm.get(o).native) {
        Some(Native::Xml(id)) if index == 0 => Some(*id),
        Some(Native::XmlList(list)) => list.items.get(index).copied(),
        _ => None,
    };
    id.map_or(Value::Undefined, |id| wrap(vm, id))
}

/// `==` when at least one side is XML.
pub fn equals(vm: &mut Vm, a: &Value, b: &Value) -> Res<bool> {
    let (first, second) = (items(vm, a), items(vm, b));
    if let (Some(x), Some(y)) = (&first, &second) {
        let both_text = |x: &[Id], y: &[Id]| {
            let text = |l: &[Id]| {
                matches!(l, [one] if matches!(vm.xml.node(*one).kind, Kind::Text | Kind::Attribute))
            };
            (text(x) && vm.xml.list_simple(y)) || (text(y) && vm.xml.list_simple(x))
        };
        if both_text(x, y) {
            return Ok(to_text(vm, a) == to_text(vm, b));
        }
        return Ok(x.len() == y.len() && x.iter().zip(y).all(|(a, b)| vm.xml.same(*a, *b)));
    }
    let (list, xml, other) = match (&first, &second) {
        (Some(list), _) => (list, a, b),
        (_, Some(list)) => (list, b, a),
        _ => return Ok(false),
    };
    if other.is_nothing() {
        return Ok(list.is_empty() && matches!(other, Value::Undefined));
    }
    let text = Value::Str(to_text(vm, xml).unwrap_or_else(|| Str::new("")));
    if vm.xml.list_simple(list) {
        return vm.equals(&text, other);
    }
    let other = vm.to_str(other)?;
    Ok(vm.strict_equals(&text, &Value::Str(other)))
}

/// `a + b` for two pieces of XML makes a list of both.
pub fn join(vm: &mut Vm, a: &Value, b: &Value) -> Option<Value> {
    let mut all = items(vm, a)?;
    all.extend(items(vm, b)?);
    Some(wrap_list(vm, all, None))
}

/// Calls a method that XML itself does not have: a single plain value acts
/// like its text.
pub fn call_on_text(vm: &mut Vm, value: &Value, name: &PropName, args: &[Value]) -> Res<Value> {
    let list = items(vm, value).unwrap_or_default();
    let public = PropName::new(Rc::new([crate::vm::PUBLIC, AS3]), name.key.clone());
    if vm.xml.list_simple(&list) {
        let text = Value::Str(to_text(vm, value).unwrap_or_else(|| Str::new("")));
        if vm.has_property(&text, &public)? {
            return vm.call_property(&text, &public, args);
        }
    }
    Err(vm.type_error(1006, &format!("{} is not a function.", name.text())))
}

// ----- Classes -----

fn one_of(vm: &mut Vm, value: &Value, method: &str) -> Res<Id> {
    match items(vm, value).unwrap_or_default()[..] {
        [one] => Ok(one),
        _ => {
            let message = format!("The {method} method only works on lists containing one item.");
            Err(vm.type_error(1086, &message))
        }
    }
}

fn xml_from(vm: &mut Vm, args: &[Value], copy: bool) -> Res<Value> {
    let value = arg(args, 0);
    if value.is_nothing() {
        let id = vm.xml.new_text(Kind::Text, Str::new(""));
        return Ok(wrap(vm, id));
    }
    let one = match target(vm, &value) {
        Some(Target::One(id)) if copy => Some(vm.xml.copy(id)),
        Some(Target::One(_)) => return Ok(value),
        Some(Target::Many(_)) => match items(vm, &value).unwrap_or_default()[..] {
            [one] => Some(if copy { vm.xml.copy(one) } else { one }),
            _ => None,
        },
        None => {
            let text = vm.to_str(&value)?;
            let found = parse(vm, &text)?;
            let elements: Vec<Id> =
                found.iter().copied().filter(|i| vm.xml.node(*i).kind == Kind::Element).collect();
            match (&found[..], &elements[..]) {
                ([], _) => Some(vm.xml.new_text(Kind::Text, Str::new(""))),
                ([one], _) => Some(*one),
                (all, [one]) if all.iter().all(|i| vm.xml.node(*i).kind != Kind::Text) => Some(*one),
                _ => None,
            }
        }
    };
    match one {
        Some(id) => Ok(wrap(vm, id)),
        None => {
            let message = "The markup in the document following the root element must be well-formed.";
            Err(vm.type_error(1088, message))
        }
    }
}

fn list_from(vm: &mut Vm, args: &[Value], copy: bool) -> Res<Value> {
    let value = arg(args, 0);
    if value.is_nothing() {
        return Ok(wrap_list(vm, Vec::new(), None));
    }
    match target(vm, &value) {
        Some(Target::Many(_)) if !copy => Ok(value),
        Some(_) => {
            let items = items(vm, &value).unwrap_or_default();
            Ok(wrap_list(vm, items, None))
        }
        None => {
            let text = vm.to_str(&value)?;
            let found = parse(vm, &text)?;
            Ok(wrap_list(vm, found, None))
        }
    }
}

fn select(vm: &mut Vm, this: &Value, wanted: impl Fn(&Node) -> bool) -> Value {
    let mut out = Vec::new();
    for item in items(vm, this).unwrap_or_default() {
        let children = &vm.xml.node(item).children;
        out.extend(children.iter().filter(|c| wanted(vm.xml.node(**c))));
    }
    wrap_list(vm, out, None)
}

fn name_value(vm: &mut Vm, name: &QName) -> Value {
    let native = Native::QName(Some(name.uri.clone()), name.local.clone());
    Value::Object(vm.alloc_with(vm.core.qname, native))
}

fn space_value(vm: &mut Vm, space: &Space) -> Value {
    let native = Native::Namespace(space.0.clone(), space.1.clone());
    Value::Object(vm.alloc_with(vm.core.namespace, native))
}

fn to_space(vm: &mut Vm, value: &Value) -> Res<Space> {
    if let Value::Object(o) = value {
        match &vm.get(*o).native {
            Native::Namespace(prefix, uri) => return Ok((prefix.clone(), uri.clone())),
            Native::QName(Some(uri), _) => return Ok((None, uri.clone())),
            _ => {}
        }
    }
    let uri = vm.to_str(value)?;
    let prefix = uri.is_empty().then(|| uri.clone());
    Ok((prefix, uri))
}

fn child(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let name = to_name(vm, &arg(args, 0))?;
    if let Key::Index(index) = name.key {
        let mut out = Vec::new();
        for item in items(vm, this).unwrap_or_default() {
            out.extend(vm.xml.node(item).children.get(index as usize));
        }
        return Ok(wrap_list(vm, out, None));
    }
    Ok(get(vm, this, &name).unwrap_or_default())
}

fn attribute(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut name = to_name(vm, &arg(args, 0))?;
    name.attribute = true;
    Ok(get(vm, this, &name).unwrap_or_default())
}

fn everything(attribute: bool) -> PropName {
    let mut name = PropName::new(Rc::new([]), Key::Str(Str::new("*")));
    (name.any, name.attribute) = (true, attribute);
    name
}

/// Adds nodes at a place given by a neighbour.
fn insert_near(vm: &mut Vm, this: &Value, args: &[Value], after: bool) -> Res<Value> {
    let id = one_of(vm, this, if after { "insertChildAfter" } else { "insertChildBefore" })?;
    if vm.xml.node(id).kind != Kind::Element {
        return Ok(Value::Undefined);
    }
    let near = arg(args, 0);
    let children = &vm.xml.node(id).children;
    let at = if near.is_nothing() {
        if after { 0 } else { children.len() }
    } else {
        let other = items(vm, &near).and_then(|i| i.first().copied());
        match children.iter().position(|c| Some(*c) == other) {
            Some(at) => at + after as usize,
            None => return Ok(Value::Undefined),
        }
    };
    insert_all(vm, id, at, &arg(args, 1))?;
    Ok(this.clone())
}

/// Unlike an assignment, this moves nodes instead of copying them. A node is
/// only ever in one place, which rules out loops.
fn insert_all(vm: &mut Vm, id: Id, at: usize, value: &Value) -> Res<()> {
    check_loop(vm, id, value)?;
    let new = match items(vm, value) {
        Some(list) if list.iter().all(|i| vm.xml.node(*i).kind != Kind::Attribute) => list,
        Some(_) => incoming(vm, value)?,
        None => {
            // Anything else is read as markup.
            let text = Value::Str(vm.to_str(value)?);
            let new = xml_from(vm, &[text], false)?;
            items(vm, &new).unwrap_or_default()
        }
    };
    for (offset, child) in new.into_iter().enumerate() {
        let node = vm.xml.node(child);
        let copy = node.parent == Some(id) || node.kind == Kind::Text;
        let child = if copy { vm.xml.copy(child) } else { child };
        vm.xml.insert(id, at.saturating_add(offset), child);
    }
    Ok(())
}

fn methods(mut builder: crate::vm::Builder<'_>) -> crate::vm::Builder<'_> {
    let list: &[(&'static str, NativeFn)] = &[
        ("toString", |vm, this, _| Ok(to_text(vm, this).map_or(Value::Null, Value::Str))),
        ("toXMLString", |vm, this, _| Ok(to_markup(vm, this).map_or(Value::Null, Value::from))),
        ("toJSON", |_, _, _| Ok(Value::str("XML"))),
        ("valueOf", |_, this, _| Ok(this.clone())),
        ("length", |vm, this, _| Ok(length(vm, this).into())),
        ("child", child),
        ("attribute", attribute),
        ("attributes", |vm, this, _| {
            Ok(get(vm, this, &everything(true)).unwrap_or_default())
        }),
        ("children", |vm, this, _| Ok(get(vm, this, &everything(false)).unwrap_or_default())),
        ("elements", |vm, this, args| {
            let name =
                if args.is_empty() { everything(false) } else { to_name(vm, &args[0])? };
            let found: Vec<Id> = items(vm, this)
                .unwrap_or_default()
                .into_iter()
                .flat_map(|i| find(vm, i, &name))
                .filter(|i| vm.xml.node(*i).kind == Kind::Element)
                .collect();
            Ok(wrap_list(vm, found, None))
        }),
        ("descendants", |vm, this, args| {
            let name =
                if args.is_empty() { everything(false) } else { to_name(vm, &args[0])? };
            Ok(descendants(vm, this, name).unwrap_or_default())
        }),
        ("text", |vm, this, _| Ok(select(vm, this, |n| n.kind == Kind::Text))),
        ("comments", |vm, this, _| Ok(select(vm, this, |n| n.kind == Kind::Comment))),
        ("processingInstructions", |vm, this, args| {
            let wanted = if args.is_empty() { Str::new("*") } else { text_arg(vm, args, 0)? };
            Ok(select(vm, this, |n| {
                n.kind == Kind::Instruction
                    && (&*wanted == "*" || n.name.as_ref().is_some_and(|n| n.local == wanted))
            }))
        }),
        ("copy", |vm, this, _| {
            let copies: Vec<Id> =
                items(vm, this).unwrap_or_default().into_iter().map(|i| vm.xml.copy(i)).collect();
            if let (Some(Target::One(_)), [one]) = (target(vm, this), &copies[..]) {
                return Ok(wrap(vm, *one));
            }
            Ok(wrap_list(vm, copies, None))
        }),
        ("contains", |vm, this, args| {
            let value = arg(args, 0);
            let Some(wanted) = items(vm, &value) else { return Ok(false.into()) };
            let list = items(vm, this).unwrap_or_default();
            Ok(wanted.iter().all(|w| list.iter().any(|i| vm.xml.same(*i, *w))).into())
        }),
        ("hasSimpleContent", |vm, this, _| {
            let list = items(vm, this).unwrap_or_default();
            Ok(vm.xml.list_simple(&list).into())
        }),
        ("hasComplexContent", |vm, this, _| {
            let list = items(vm, this).unwrap_or_default();
            let element = |i: &Id| vm.xml.node(*i).kind == Kind::Element;
            let complex = list.iter().any(element) && !vm.xml.list_simple(&list);
            Ok(complex.into())
        }),
        ("hasOwnProperty", |vm, this, args| {
            let name = to_name(vm, &arg(args, 0))?;
            Ok(has(vm, this, &name).into())
        }),
        ("propertyIsEnumerable", |vm, this, args| {
            let name = to_name(vm, &arg(args, 0))?;
            Ok((matches!(name.key, Key::Index(_)) && has(vm, this, &name)).into())
        }),
        ("normalize", |vm, this, _| {
            for item in items(vm, this).unwrap_or_default() {
                normalize(vm, item);
            }
            Ok(this.clone())
        }),
        ("parent", |vm, this, _| {
            let list = items(vm, this).unwrap_or_default();
            let Some(first) = list.first() else { return Ok(Value::Undefined) };
            let parent = vm.xml.node(*first).parent;
            let same = list.iter().all(|i| vm.xml.node(*i).parent == parent);
            Ok(parent.filter(|_| same).map_or(Value::Undefined, |p| wrap(vm, p)))
        }),
        ("childIndex", |vm, this, _| {
            let id = one_of(vm, this, "childIndex")?;
            let node = vm.xml.node(id);
            let parent = node.parent.filter(|_| node.kind != Kind::Attribute);
            let at = parent.and_then(|p| vm.xml.node(p).children.iter().position(|c| *c == id));
            Ok(at.map_or(Value::Int(-1), Value::from))
        }),
        ("nodeKind", |vm, this, _| {
            let id = one_of(vm, this, "nodeKind")?;
            Ok(Value::str(match vm.xml.node(id).kind {
                Kind::Element => "element",
                Kind::Text => "text",
                Kind::Comment => "comment",
                Kind::Instruction => "processing-instruction",
                Kind::Attribute => "attribute",
            }))
        }),
        ("name", |vm, this, _| {
            let id = one_of(vm, this, "name")?;
            let name = vm.xml.node(id).name.clone();
            Ok(name.map_or(Value::Null, |n| name_value(vm, &n)))
        }),
        ("localName", |vm, this, _| {
            let id = one_of(vm, this, "localName")?;
            let name = vm.xml.node(id).name.as_ref();
            Ok(name.map_or(Value::Null, |n| Value::Str(n.local.clone())))
        }),
        ("setName", |vm, this, args| {
            let id = one_of(vm, this, "setName")?;
            let value = arg(args, 0);
            let mut new = match &value {
                Value::Object(o) => match &vm.get(*o).native {
                    Native::QName(uri, local) => Some(QName {
                        uri: uri.clone().unwrap_or_else(|| Str::new("")),
                        local: local.clone(),
                        prefix: None,
                    }),
                    _ => None,
                },
                _ => None,
            };
            if new.is_none() {
                let local = vm.to_str(&value)?;
                new = Some(QName { uri: Str::new(""), local, prefix: None });
            }
            if let Some(name) = &new {
                check_name(vm, &name.local)?;
            }
            if !matches!(vm.xml.node(id).kind, Kind::Text | Kind::Comment) {
                vm.xml.node_mut(id).name = new;
            }
            Ok(Value::Undefined)
        }),
        ("setLocalName", |vm, this, args| {
            let id = one_of(vm, this, "setLocalName")?;
            let value = arg(args, 0);
            let local = match value.object().map(|o| &vm.get(o).native) {
                Some(Native::QName(_, local)) => local.clone(),
                _ => vm.to_str(&value)?,
            };
            check_name(vm, &local)?;
            if let Some(name) = &mut vm.xml.node_mut(id).name {
                name.local = local;
            }
            Ok(Value::Undefined)
        }),
        ("namespace", |vm, this, args| {
            let id = one_of(vm, this, "namespace")?;
            let known = vm.xml.known_spaces(id);
            if !args.is_empty() {
                let prefix = text_arg(vm, args, 0)?;
                let found = known.iter().find(|s| s.0.as_ref() == Some(&prefix));
                return Ok(found.map_or(Value::Undefined, |s| space_value(vm, s)));
            }
            let Some(name) = vm.xml.node(id).name.clone() else { return Ok(Value::Null) };
            let plain = |s: &&Space| s.1 == name.uri && (name.prefix.is_none() || s.0 == name.prefix);
            let space = known.iter().find(plain).cloned();
            let blank = name.uri.is_empty().then(|| Str::new(""));
            let space = space.unwrap_or((name.prefix.or(blank), name.uri));
            Ok(space_value(vm, &space))
        }),
        ("setNamespace", |vm, this, args| {
            let id = one_of(vm, this, "setNamespace")?;
            let (prefix, uri) = to_space(vm, &arg(args, 0))?;
            let kind = vm.xml.node(id).kind;
            let parent = vm.xml.node(id).parent;
            if let Some(name) = &mut vm.xml.node_mut(id).name {
                (name.prefix, name.uri) = (prefix.clone(), uri.clone());
            }
            let owner = if kind == Kind::Attribute { parent } else { Some(id) };
            if let Some(owner) = owner.filter(|_| prefix.is_some()) {
                add_space(vm, owner, (prefix, uri));
            }
            Ok(Value::Undefined)
        }),
        ("addNamespace", |vm, this, args| {
            let id = one_of(vm, this, "addNamespace")?;
            let space = to_space(vm, &arg(args, 0))?;
            if vm.xml.node(id).kind == Kind::Element {
                add_space(vm, id, space);
            }
            Ok(this.clone())
        }),
        ("removeNamespace", |vm, this, args| {
            let id = one_of(vm, this, "removeNamespace")?;
            let (prefix, uri) = to_space(vm, &arg(args, 0))?;
            let mut pending = vec![id];
            while let Some(id) = pending.pop() {
                let node = vm.xml.node(id);
                let used = |n: &Node| n.name.as_ref().is_some_and(|n| n.uri == uri);
                if used(node) || node.attributes.iter().any(|a| used(vm.xml.node(*a))) {
                    continue;
                }
                pending.extend(&node.children);
                vm.xml
                    .node_mut(id)
                    .spaces
                    .retain(|s| s.1 != uri || (prefix.is_some() && s.0 != prefix));
            }
            Ok(this.clone())
        }),
        ("inScopeNamespaces", |vm, this, _| {
            let id = one_of(vm, this, "inScopeNamespaces")?;
            let mut known = vm.xml.known_spaces(id);
            if known.is_empty() {
                known.push((Some(Str::new("")), Str::new("")));
            }
            let list = known.iter().map(|s| space_value(vm, s)).collect();
            Ok(vm.new_array(list))
        }),
        ("namespaceDeclarations", |vm, this, _| {
            let id = one_of(vm, this, "namespaceDeclarations")?;
            let own = vm.xml.node(id).spaces.clone();
            let above = match vm.xml.node(id).parent {
                Some(parent) => vm.xml.known_spaces(parent),
                None => Vec::new(),
            };
            let new = own.iter().filter(|s| !above.contains(s));
            let list = new.map(|s| space_value(vm, s)).collect();
            Ok(vm.new_array(list))
        }),
        ("appendChild", |vm, this, args| {
            let id = one_of(vm, this, "appendChild")?;
            if vm.xml.node(id).kind == Kind::Element {
                let mut value = arg(args, 0);
                if !is_xml(vm, &value) {
                    // Text goes into another element like the last one.
                    let text = vm.to_str(&value)?;
                    let mut new = vm.xml.new_text(Kind::Text, text);
                    let last = vm.xml.node(id).children.last().map(|c| vm.xml.node(*c));
                    if let Some(name) = last.and_then(|l| l.name.clone()) {
                        let wrapper = vm.xml.new_element(name);
                        vm.xml.insert(wrapper, 0, new);
                        new = wrapper;
                    }
                    value = wrap(vm, new);
                }
                insert_all(vm, id, usize::MAX, &value)?;
            }
            Ok(this.clone())
        }),
        ("prependChild", |vm, this, args| {
            let id = one_of(vm, this, "prependChild")?;
            if vm.xml.node(id).kind == Kind::Element {
                insert_all(vm, id, 0, &arg(args, 0))?;
            }
            Ok(this.clone())
        }),
        ("insertChildAfter", |vm, this, args| insert_near(vm, this, args, true)),
        ("insertChildBefore", |vm, this, args| insert_near(vm, this, args, false)),
        ("setChildren", |vm, this, args| {
            let id = one_of(vm, this, "setChildren")?;
            if vm.xml.node(id).kind == Kind::Element {
                let new = incoming(vm, &arg(args, 0))?;
                check_depth(vm, id, &new)?;
                vm.xml.clear(id);
                for child in new {
                    vm.xml.insert(id, usize::MAX, child);
                }
            }
            Ok(this.clone())
        }),
        ("replace", |vm, this, args| {
            let id = one_of(vm, this, "replace")?;
            if vm.xml.node(id).kind != Kind::Element {
                return Ok(this.clone());
            }
            let name = to_name(vm, &arg(args, 0))?;
            let mut value = arg(args, 1);
            if !is_xml(vm, &value) {
                let text = vm.to_str(&value)?;
                value = from_text(vm, text.to_string())?;
            }
            let found = match name.key {
                Key::Index(index) => {
                    vm.xml.node(id).children.get(index as usize).copied().into_iter().collect()
                }
                _ => find(vm, id, &name),
            };
            let Some(first) = found.first() else { return Ok(this.clone()) };
            let at = vm.xml.node(id).children.iter().position(|c| c == first).unwrap_or(0);
            let new = incoming(vm, &value)?;
            check_depth(vm, id, &new)?;
            found.iter().for_each(|f| vm.xml.detach(*f));
            for (offset, child) in new.into_iter().enumerate() {
                vm.xml.insert(id, at + offset, child);
            }
            Ok(this.clone())
        }),
    ];
    for (name, code) in list {
        builder = builder.method_in(AS3, name, *code).proto(name, *code);
    }
    builder
}

fn good_name(name: &str) -> bool {
    name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.') || !c.is_ascii())
        && name.starts_with(|c: char| c.is_alphabetic() || c == '_' || !c.is_ascii())
}

fn check_name(vm: &mut Vm, name: &str) -> Res<()> {
    if good_name(name) {
        return Ok(());
    }
    Err(vm.type_error(1117, &format!("Invalid XML name: {name}.")))
}

fn add_space(vm: &mut Vm, id: Id, space: Space) {
    let node = vm.xml.node_mut(id);
    if space.0.is_some() {
        node.spaces.retain(|s| s.0 != space.0);
    }
    if !node.spaces.contains(&space) {
        node.spaces.push(space);
    }
}

/// Joins neighbouring texts and drops empty ones.
fn normalize(vm: &mut Vm, id: Id) {
    let mut last: Option<Id> = None;
    for child in vm.xml.node(id).children.clone() {
        if vm.xml.node(child).kind != Kind::Text {
            last = None;
            normalize(vm, child);
            continue;
        }
        let text = vm.xml.node(child).text.clone();
        if text.trim().is_empty() {
            vm.xml.detach(child);
        } else if let Some(last) = last {
            let joined = format!("{}{}", &*vm.xml.node(last).text, &*text);
            vm.xml.node_mut(last).text = Str::from(joined);
            vm.xml.detach(child);
        } else {
            last = Some(child);
        }
    }
}

/// Reads all settings into an object.
fn settings(vm: &mut Vm, flags: [bool; 4], indent: i32) -> Value {
    let object = vm.new_object();
    for (name, on) in SETTINGS.iter().zip(flags) {
        vm.get_mut(object).table_mut().set(key(name), Value::Bool(on));
    }
    vm.get_mut(object).table_mut().set(key("prettyIndent"), Value::Int(indent));
    Value::Object(object)
}

macro_rules! setting {
    ($index:literal) => {
        (
            (|vm, _, _| Ok(vm.xml.settings[$index].into())) as NativeFn,
            (|vm, _, args| {
                vm.xml.settings[$index] = arg(args, 0).to_bool();
                Ok(Value::Undefined)
            }) as NativeFn,
        )
    };
}

pub fn register(vm: &mut Vm) {
    let accessors = [setting!(0), setting!(1), setting!(2), setting!(3)];
    let mut builder = methods(vm.define("", "XML", "Object").dynamic())
        .construct(|vm, _, args| xml_from(vm, args, true))
        .call(|vm, _, args| xml_from(vm, args, false));
    for (name, (get, set)) in SETTINGS.into_iter().zip(accessors) {
        builder = builder.static_accessor(name, get, Some(set));
    }
    builder
        .static_accessor(
            "prettyIndent",
            |vm, _, _| Ok(vm.xml.indent.into()),
            Some(|vm, _, args| {
                vm.xml.indent = int_arg(vm, args, 0, 2)?;
                Ok(Value::Undefined)
            }),
        )
        .static_method("settings", |vm, _, _| {
            let (flags, indent) = (vm.xml.settings, vm.xml.indent);
            Ok(settings(vm, flags, indent))
        })
        .static_method("defaultSettings", |vm, _, _| Ok(settings(vm, [true; 4], 2)))
        .static_method("setSettings", |vm, _, args| {
            let new = arg(args, 0);
            if new.object().is_none() {
                (vm.xml.settings, vm.xml.indent) = ([true; 4], 2);
                return Ok(Value::Undefined);
            }
            for (index, name) in SETTINGS.iter().enumerate() {
                if let Value::Bool(on) = vm.get_property(&new, &PropName::public(name))? {
                    vm.xml.settings[index] = on;
                }
            }
            let indent = vm.get_property(&new, &PropName::public("prettyIndent"))?;
            if indent.is_number() {
                vm.xml.indent = vm.to_i32(&indent)?;
            }
            Ok(Value::Undefined)
        })
        .is_final()
        .build();
    methods(vm.define("", "XMLList", "Object").dynamic())
        .construct(|vm, _, args| list_from(vm, args, true))
        .call(|vm, _, args| list_from(vm, args, false))
        .is_final()
        .build();
}
