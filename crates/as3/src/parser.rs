//! Turns source into a tree.

use std::rc::Rc;

use crate::lexer::{self, Kind, Token};
use crate::tree::*;
use crate::{Fault, Parsed};

/// How deep code can be nested before we give up on it.
const MAX_DEPTH: usize = 1000;

pub fn parse(text: &str) -> Parsed<File> {
    let mut parser = Parser {
        tokens: lexer::tokens(text)?,
        next: 0,
        depth: 0,
        no_in: false,
        file: File::default(),
        facts: vec![Facts::default()],
        embed: None,
        owner: String::new(),
    };
    parser.file()?;
    Ok(parser.file)
}

struct Parser {
    tokens: Vec<Token>,
    next: usize,
    depth: usize,
    /// Set in the first part of a `for`, where `in` is not an operator.
    no_in: bool,
    file: File,
    /// One for each function we are in.
    facts: Vec<Facts>,
    /// An `[Embed]` that waits for its class or variable: where it is and what
    /// it says.
    embed: Option<(usize, Vec<(String, String)>)>,
    /// The class we are in.
    owner: String,
}

fn node(at: usize, kind: Expr) -> Node {
    Node { at, kind }
}

/// Words that cannot be names.
fn is_reserved(word: &str) -> bool {
    matches!(
        word,
        "as" | "break" | "case" | "catch" | "class" | "const" | "continue" | "default" | "delete" | "do" | "else"
            | "extends" | "false" | "finally" | "for" | "function" | "if" | "implements" | "import" | "in"
            | "instanceof" | "interface" | "internal" | "is" | "new" | "null" | "package" | "private"
            | "protected" | "public" | "return" | "super" | "switch" | "this" | "throw" | "true" | "try"
            | "typeof" | "use" | "var" | "void" | "while" | "with"
    )
}

/// How tightly an operator binds. Higher goes first.
fn strength(sign: &str) -> Option<u8> {
    Some(match sign {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" | "===" | "!==" => 6,
        "<" | ">" | "<=" | ">=" | "is" | "as" | "in" | "instanceof" => 7,
        "<<" | ">>" | ">>>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => return None,
    })
}

impl Parser {
    // ----- Tokens -----

    fn token(&self) -> &Token {
        &self.tokens[self.next]
    }

    fn at(&self) -> usize {
        self.token().at
    }

    fn advance(&mut self) -> Token {
        let token = self.token().clone();
        self.next = (self.next + 1).min(self.tokens.len() - 1);
        token
    }

    fn fail<T>(&self, message: impl Into<String>) -> Parsed<T> {
        Err(Fault { at: self.at(), message: message.into() })
    }

    fn is(&self, sign: &str) -> bool {
        matches!(&self.token().kind, Kind::Sign(s) if *s == sign)
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(&self.token().kind, Kind::Word(w) if w == word)
    }

    /// True if the token after this one is a word on the same line.
    fn word_follows(&self) -> bool {
        self.tokens.get(self.next + 1).is_some_and(|t| matches!(t.kind, Kind::Word(_)) && !t.starts_line)
    }

    fn take(&mut self, sign: &str) -> bool {
        let found = self.is(sign);
        if found {
            self.advance();
        }
        found
    }

    fn take_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        if found {
            self.advance();
        }
        found
    }

    fn found(&self) -> String {
        match &self.token().kind {
            Kind::Word(word) => format!("'{word}'"),
            Kind::Sign(sign) => format!("'{sign}'"),
            Kind::Number(_) => "a number".into(),
            Kind::Text(_) => "text".into(),
            Kind::Regex(..) => "a regular expression".into(),
            Kind::End => "the end of the file".into(),
        }
    }

    fn expect(&mut self, sign: &str) -> Parsed<()> {
        if self.take(sign) { Ok(()) } else { self.fail(format!("expected '{sign}' but found {}", self.found())) }
    }

    fn expect_word(&mut self, word: &str) -> Parsed<()> {
        if self.take_word(word) { Ok(()) } else { self.fail(format!("expected '{word}' but found {}", self.found())) }
    }

    /// A name of something new.
    fn name(&mut self) -> Parsed<String> {
        match &self.token().kind {
            Kind::Word(word) if !is_reserved(word) => {
                let word = word.clone();
                self.advance();
                Ok(word)
            }
            _ => self.fail(format!("expected a name but found {}", self.found())),
        }
    }

    /// Statements can end without `;` at the end of a line or block.
    fn end_statement(&mut self) -> Parsed<()> {
        if self.take(";") || self.is("}") || self.token().starts_line {
            return Ok(());
        }
        self.fail(format!("expected ';' but found {}", self.found()))
    }

    fn deeper<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth > MAX_DEPTH {
            return self.fail("this code is nested too deeply");
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn facts(&mut self) -> &mut Facts {
        if self.facts.is_empty() {
            self.facts.push(Facts::default());
        }
        let last = self.facts.len() - 1;
        &mut self.facts[last]
    }

    // ----- Files and classes -----

    fn file(&mut self) -> Parsed<()> {
        while self.token().kind != Kind::End {
            if self.is_word("package") {
                self.advance();
                if !self.is("{") {
                    self.file.package = self.path()?;
                }
                self.expect("{")?;
                while !self.take("}") {
                    if self.token().kind == Kind::End {
                        return self.fail("this package has no closing '}'");
                    }
                    self.item(true)?;
                }
            } else {
                self.item(false)?;
            }
        }
        self.no_embed()
    }

    /// Names with dots between them.
    fn path(&mut self) -> Parsed<String> {
        let mut path = self.name()?;
        while self.is(".") {
            self.advance();
            path.push('.');
            if self.take("*") {
                path.push('*');
                break;
            }
            path.push_str(&self.name()?);
        }
        Ok(path)
    }

    /// Something directly in a file or package.
    fn item(&mut self, in_package: bool) -> Parsed<()> {
        if self.take(";") {
            return Ok(());
        }
        if self.is("[") && self.settings()? {
            return Ok(());
        }
        if self.take_word("import") {
            let path = self.path()?;
            self.file.imports.push(path);
            return self.end_statement();
        }
        if self.is_word("use") {
            return self.use_namespace();
        }
        if self.is("{") {
            return self.deeper(|p| p.group(in_package));
        }
        let attributes = self.attributes()?;
        let at = self.at();
        if self.is_word("namespace") && self.word_follows() {
            return self.new_namespace(attributes, in_package);
        }
        if self.is_word("class") || self.is_word("interface") {
            let class = self.class(attributes, in_package)?;
            self.file.classes.push(class);
            return Ok(());
        }
        self.no_embed()?;
        if self.is_word("function") && self.word_follows() {
            self.advance();
            let name = self.name()?;
            let item = Rc::new(self.function(at, name)?);
            self.file.functions.push(Global { attributes, in_package, item });
            return Ok(());
        }
        let known = self.facts().variables.len();
        let statement = self.statement()?;
        // Anything declared here can be used by the classes of this file too.
        let constant = matches!(&self.tokens_from(at).kind, Kind::Word(w) if w == "const");
        for (name, kind) in self.facts().variables.split_off(known) {
            if !self.file.variables.iter().any(|v| v.item.0 == name) {
                self.file.variables.push(Global { attributes: attributes.clone(), in_package, item: (name, kind, constant) });
            }
        }
        let functions = std::mem::take(&mut self.facts().functions);
        let global = |item| Global { attributes: attributes.clone(), in_package, item };
        self.file.functions.extend(functions.into_iter().map(global));
        self.file.statements.push(statement);
        Ok(())
    }

    fn tokens_from(&self, at: usize) -> &Token {
        let index = self.tokens.partition_point(|t| t.at < at);
        &self.tokens[index.min(self.tokens.len() - 1)]
    }

    /// A block outside of classes. It can hold classes too.
    fn group(&mut self, in_package: bool) -> Parsed<()> {
        let start = self.at();
        self.expect("{")?;
        while !self.take("}") {
            if self.token().kind == Kind::End {
                return Err(Fault { at: start, message: "this '{' has no closing '}'".into() });
            }
            self.item(in_package)?;
        }
        Ok(())
    }

    fn use_namespace(&mut self) -> Parsed<()> {
        self.advance();
        self.expect_word("namespace")?;
        loop {
            let at = self.at();
            let path = self.path()?;
            self.file.opened.push((at, path));
            if !self.take(",") {
                return self.end_statement();
            }
        }
    }

    fn new_namespace(&mut self, attributes: Attributes, in_package: bool) -> Parsed<()> {
        self.advance();
        let at = self.at();
        let name = self.name()?;
        let address = if self.take("=") {
            match self.token().kind.clone() {
                Kind::Text(text) => {
                    self.advance();
                    Address::Text(text)
                }
                _ => Address::Like(self.path()?),
            }
        } else {
            Address::Own
        };
        self.file.spaces.push(Global { attributes, in_package, item: Space { at, name, address } });
        self.end_statement()
    }

    /// Notes such as `[SWF(width="640")]`. False if it is something else.
    fn settings(&mut self) -> Parsed<bool> {
        let (start, at) = (self.next, self.at());
        self.advance();
        let Kind::Word(name) = self.token().kind.clone() else {
            self.next = start;
            return Ok(false);
        };
        self.advance();
        let mut found = Vec::new();
        if self.take("(") {
            while !self.take(")") {
                let (Kind::Word(word) | Kind::Text(word)) = self.advance().kind else {
                    self.next = start;
                    return Ok(false);
                };
                if self.take("=") {
                    let value = match self.advance().kind {
                        Kind::Text(text) | Kind::Word(text) => text,
                        Kind::Number(number) => number.to_string(),
                        _ => return self.fail("expected a value"),
                    };
                    found.push((word, value));
                } else {
                    // `[Embed("ball.png")]`
                    found.push(("source".into(), word));
                }
                self.take(",");
            }
        }
        if !self.take("]") {
            self.next = start;
            return Ok(false);
        }
        match name.as_str() {
            "SWF" => self.file.settings.extend(found),
            "Embed" => {
                self.no_embed()?;
                self.embed = Some((at, found));
            }
            _ => {}
        }
        Ok(true)
    }

    /// Complains about an `[Embed]` with nothing to go with.
    fn no_embed(&mut self) -> Parsed<()> {
        match self.embed.take() {
            Some((at, _)) => Err(Fault { at, message: "[Embed] goes before a class or a variable of type Class".into() }),
            None => Ok(()),
        }
    }

    /// Notes that a class stands for a file.
    fn add_embed(&mut self, class: &str, at: usize, options: Vec<(String, String)>) -> Parsed<Asset> {
        let fail = |message: String| Err(Fault { at, message });
        let find = |name: &str| options.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
        let Some(source) = find("source").filter(|s| !s.is_empty()) else {
            return fail("[Embed] needs a file, such as [Embed(source=\"ball.png\")]".into());
        };
        let ending = source.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
        let kind = match (find("mimeType").as_deref(), ending.as_str()) {
            (Some("application/octet-stream"), _) => Asset::Data,
            (Some("image/png" | "image/jpeg" | "image/jpg"), _) | (None, "png" | "jpg" | "jpeg") => Asset::Picture,
            (Some("audio/mpeg" | "audio/mp3" | "audio/wav"), _) | (None, "mp3" | "wav") => Asset::Sound,
            (Some("application/x-font" | "application/x-font-truetype" | "application/x-font-opentype"), _)
            | (None, "ttf" | "otf") => Asset::Font,
            (Some(other), _) => return fail(format!("files of type {other} cannot be embedded")),
            (None, _) => {
                return fail(format!(
                    "{source} is not a picture (PNG, JPEG), sound (MP3, WAV) or font (TTF, OTF). \
                     Add mimeType=\"application/octet-stream\" to embed it as plain data"
                ));
            }
        };
        let package = &self.file.package;
        let class = if package.is_empty() { class.to_string() } else { format!("{package}.{class}") };
        self.file.embeds.push(Embed { at, class, source, kind, options });
        Ok(kind)
    }

    /// Makes a class for the file that a variable stands for.
    fn embed_in(&mut self, variable: &mut Variable) -> Parsed<()> {
        let Some((at, options)) = self.embed.take() else { return Ok(()) };
        let is_class = matches!(&variable.kind, Type::Name(name) if name == "Class") || variable.kind == Type::Any;
        if !is_class || variable.value.is_some() {
            let message = "a variable with [Embed] has to be of type Class, without a value";
            return Err(Fault { at: variable.at, message: message.into() });
        }
        // Flash's compiler makes the same names, and games look them up.
        let name = format!("{}_{}", self.owner, variable.name);
        let (base, flex) = match self.add_embed(&name, at, options)? {
            Asset::Data => ("flash.utils.ByteArray", "mx.core.ByteArrayAsset"),
            Asset::Picture => ("flash.display.Bitmap", "mx.core.BitmapAsset"),
            Asset::Sound => ("flash.media.Sound", "mx.core.SoundAsset"),
            Asset::Font => ("flash.text.Font", "mx.core.FontAsset"),
        };
        let uses_flex = self.file.imports.iter().any(|path| path == flex || path == "mx.core.*");
        variable.value = Some(node(variable.at, Expr::Name(name.clone())));
        self.file.classes.push(Class {
            at,
            name,
            attributes: Attributes { access: Access::Public, ..Attributes::default() },
            in_package: true,
            is_interface: false,
            is_made: true,
            base: Some(if uses_flex { flex } else { base }.into()),
            interfaces: Vec::new(),
            members: Vec::new(),
            facts: Facts::default(),
        });
        Ok(())
    }

    fn attributes(&mut self) -> Parsed<Attributes> {
        let mut out = Attributes::default();
        loop {
            // These are ordinary names unless a declaration comes after them.
            if !self.word_follows() && !self.is_word("public") {
                return Ok(out);
            }
            let Kind::Word(word) = &self.token().kind else { return Ok(out) };
            match word.as_str() {
                "public" => out.access = Access::Public,
                "private" => out.access = Access::Private,
                "protected" => out.access = Access::Protected,
                "internal" => out.access = Access::Internal,
                "static" => out.is_static = true,
                "final" => out.is_final = true,
                "override" => out.is_override = true,
                "dynamic" => out.is_dynamic = true,
                "native" => return self.fail("native functions need code inside the player"),
                "namespace" => return Ok(out),
                _ => {
                    let declares = matches!(
                        &self.tokens[self.next + 1].kind,
                        Kind::Word(w) if matches!(
                            w.as_str(),
                            "function" | "var" | "const" | "class" | "interface" | "static" | "final" | "override"
                                | "dynamic" | "native" | "namespace"
                        )
                    );
                    if is_reserved(word) || !declares {
                        return Ok(out);
                    }
                    out.space = Some(word.clone());
                }
            }
            self.advance();
        }
    }

    fn class(&mut self, attributes: Attributes, in_package: bool) -> Parsed<Class> {
        let at = self.at();
        let is_interface = self.is_word("interface");
        self.advance();
        let name = self.name()?;
        let (mut base, mut interfaces) = (None, Vec::new());
        if self.take_word("extends") {
            if is_interface {
                interfaces.push(self.path()?);
                while self.take(",") {
                    interfaces.push(self.path()?);
                }
            } else {
                base = Some(self.path()?);
            }
        }
        if self.take_word("implements") {
            interfaces.push(self.path()?);
            while self.take(",") {
                interfaces.push(self.path()?);
            }
        }
        if let Some((at, options)) = self.embed.take() {
            if base.is_none() || !in_package {
                let message = "a class with [Embed] has to be in the package and extend Bitmap, Sound, Font or ByteArray";
                return Err(Fault { at, message: message.into() });
            }
            self.add_embed(&name, at, options)?;
        }
        self.owner.clone_from(&name);
        self.expect("{")?;
        self.facts.push(Facts::default());
        let mut members = Vec::new();
        while !self.take("}") {
            if self.token().kind == Kind::End {
                return Err(Fault { at, message: format!("class {name} has no closing '}}'") });
            }
            if self.take(";") || (self.is("[") && self.settings()?) {
                continue;
            }
            if self.is_word("use") {
                self.use_namespace()?;
                continue;
            }
            if self.take_word("import") {
                let path = self.path()?;
                self.file.imports.push(path);
                self.end_statement()?;
                continue;
            }
            self.member(is_interface, &mut members)?;
            self.no_embed()?;
        }
        self.no_embed()?;
        let facts = self.facts.pop().unwrap_or_default();
        Ok(Class { at, name, attributes, in_package, is_interface, is_made: false, base, interfaces, members, facts })
    }

    fn member(&mut self, in_interface: bool, members: &mut Vec<Member>) -> Parsed<()> {
        let mut attributes = self.attributes()?;
        let at = self.at();
        if in_interface {
            attributes.access = Access::Public;
            if self.is("{") {
                // Never runs.
                self.block()?;
                return Ok(());
            }
        }
        if self.is_word("namespace") && self.word_follows() {
            return self.new_namespace(attributes, false);
        }
        if (self.is_word("var") || self.is_word("const")) && !in_interface {
            let constant = self.is_word("const");
            self.advance();
            loop {
                let mut variable = self.variable()?;
                self.embed_in(&mut variable)?;
                members.push(Member::Variable { attributes: attributes.clone(), constant, variable });
                if !self.take(",") {
                    return self.end_statement();
                }
            }
        }
        if self.is_word("function") && self.word_follows() {
            self.advance();
            let mut accessor = Accessor::None;
            if (self.is_word("get") || self.is_word("set")) && self.word_follows() {
                accessor = if self.is_word("get") { Accessor::Get } else { Accessor::Set };
                self.advance();
            }
            let name = self.name()?;
            let function = Rc::new(self.function(at, name)?);
            if function.body.is_none() != in_interface {
                let message = if in_interface {
                    "functions in an interface have no code"
                } else {
                    "this function has no code"
                };
                return Err(Fault { at, message: message.into() });
            }
            members.push(Member::Function { attributes, accessor, function });
            return Ok(());
        }
        if in_interface {
            return self.fail("an interface can only contain functions");
        }
        members.push(Member::Statement(self.statement()?));
        Ok(())
    }

    // ----- Functions -----

    fn kind(&mut self) -> Parsed<Type> {
        if self.take("*") {
            return Ok(Type::Any);
        }
        if self.take_word("void") {
            return Ok(Type::Void);
        }
        let mut path = self.name()?;
        while self.take(".") {
            path.push('.');
            path.push_str(&self.name()?);
        }
        if self.take(".<") {
            let inner = self.deeper(Self::kind)?;
            self.close_angle()?;
            return Ok(Type::Vector(inner.into()));
        }
        Ok(Type::Name(path))
    }

    /// Takes one `>` off a sign like `>>`.
    fn close_angle(&mut self) -> Parsed<()> {
        let at = self.next;
        match &mut self.tokens[at].kind {
            Kind::Sign(">") => {
                self.advance();
                Ok(())
            }
            Kind::Sign(sign) if sign.starts_with('>') => {
                let rest: &'static str = sign;
                *sign = &rest[1..];
                self.tokens[at].at += 1;
                Ok(())
            }
            _ => self.fail("expected '>'"),
        }
    }

    fn kind_after_colon(&mut self) -> Parsed<Type> {
        // `x:*=5` reads as one sign.
        if self.take(":") {
            if self.is("*=") {
                let at = self.next;
                self.tokens[at].kind = Kind::Sign("=");
                return Ok(Type::Any);
            }
            return self.kind();
        }
        Ok(Type::Any)
    }

    /// Everything after the name of a function.
    fn function(&mut self, at: usize, name: String) -> Parsed<Function> {
        self.expect("(")?;
        self.facts.push(Facts::default());
        let (mut parameters, mut rest) = (Vec::new(), None);
        let no_in = std::mem::take(&mut self.no_in);
        while !self.take(")") {
            if self.take("...") {
                rest = Some(self.name()?);
                self.kind_after_colon()?;
                self.expect(")")?;
                break;
            }
            let name = self.name()?;
            let kind = self.kind_after_colon()?;
            let default = if self.take("=") { Some(self.assignment()?) } else { None };
            parameters.push(Parameter { name, kind, default });
            if !self.is(")") {
                self.expect(",")?;
            }
        }
        let result = self.kind_after_colon()?;
        let body = if self.is("{") {
            Some(self.deeper(Self::block)?)
        } else {
            self.end_statement()?;
            None
        };
        self.no_in = no_in;
        let facts = self.facts.pop().unwrap_or_default();
        Ok(Function { at, name, parameters, rest, result, body, facts })
    }

    fn variable(&mut self) -> Parsed<Variable> {
        let at = self.at();
        let name = self.name()?;
        let kind = self.kind_after_colon()?;
        let value = if self.take("=") { Some(self.assignment()?) } else { None };
        Ok(Variable { at, name, kind, value })
    }

    // ----- Statements -----

    fn block(&mut self) -> Parsed<Vec<Statement>> {
        let start = self.at();
        self.expect("{")?;
        let mut out = Vec::new();
        while !self.take("}") {
            if self.token().kind == Kind::End {
                return Err(Fault { at: start, message: "this '{' has no closing '}'".into() });
            }
            out.push(self.statement()?);
        }
        Ok(out)
    }

    fn statement(&mut self) -> Parsed<Statement> {
        self.deeper(|p| {
            let at = p.at();
            Ok(Statement { at, kind: p.action()? })
        })
    }

    fn condition(&mut self) -> Parsed<Node> {
        self.expect("(")?;
        let test = self.expression()?;
        self.expect(")")?;
        Ok(test)
    }

    fn target_label(&mut self) -> Parsed<Option<String>> {
        let named = matches!(&self.token().kind, Kind::Word(w) if !is_reserved(w)) && !self.token().starts_line;
        let label = if named { Some(self.name()?) } else { None };
        self.end_statement()?;
        Ok(label)
    }

    fn variables(&mut self) -> Parsed<Action> {
        self.advance();
        let mut list = Vec::new();
        loop {
            let variable = self.variable()?;
            self.facts().variables.push((variable.name.clone(), variable.kind.clone()));
            list.push(variable);
            if !self.take(",") {
                return Ok(Action::Variables(list));
            }
        }
    }

    fn action(&mut self) -> Parsed<Action> {
        let at = self.at();
        if self.is("{") {
            return Ok(Action::Block(self.block()?));
        }
        if self.take(";") {
            return Ok(Action::Nothing);
        }
        let Kind::Word(word) = self.token().kind.clone() else {
            let value = self.expression()?;
            self.end_statement()?;
            return Ok(Action::Expression(value));
        };
        match word.as_str() {
            "var" | "const" => {
                let action = self.variables()?;
                self.end_statement()?;
                Ok(action)
            }
            "function" if self.word_follows() => {
                self.advance();
                let name = self.name()?;
                let function = Rc::new(self.function(at, name)?);
                let facts = self.facts();
                facts.shares_variables = true;
                facts.functions.push(function);
                Ok(Action::Nothing)
            }
            "if" => {
                self.advance();
                let test = self.condition()?;
                let then = self.statement()?;
                let other = if self.take_word("else") { Some(Box::new(self.statement()?)) } else { None };
                Ok(Action::If(test, then.into(), other))
            }
            "while" => {
                self.advance();
                Ok(Action::While(self.condition()?, self.statement()?.into()))
            }
            "do" => {
                self.advance();
                let body = self.statement()?;
                self.expect_word("while")?;
                let test = self.condition()?;
                self.take(";");
                Ok(Action::Do(body.into(), test))
            }
            "for" => {
                self.advance();
                self.for_loop()
            }
            "return" => {
                self.advance();
                let ends = self.is(";") || self.is("}") || self.token().starts_line;
                let value = if ends { None } else { Some(self.expression()?) };
                self.end_statement()?;
                Ok(Action::Return(value))
            }
            "break" => {
                self.advance();
                Ok(Action::Break(self.target_label()?))
            }
            "continue" => {
                self.advance();
                Ok(Action::Continue(self.target_label()?))
            }
            "throw" => {
                self.advance();
                let value = self.expression()?;
                self.end_statement()?;
                Ok(Action::Throw(value))
            }
            "try" => {
                self.advance();
                self.try_block()
            }
            "switch" => {
                self.advance();
                self.switch()
            }
            "with" => {
                self.advance();
                let object = self.condition()?;
                self.facts().shares_variables = true;
                Ok(Action::With(object, self.statement()?.into()))
            }
            "namespace" if self.word_follows() => {
                self.new_namespace(Attributes::default(), false)?;
                Ok(Action::Nothing)
            }
            "import" => {
                self.advance();
                let path = self.path()?;
                self.file.imports.push(path);
                self.end_statement()?;
                Ok(Action::Nothing)
            }
            "use" => {
                self.use_namespace()?;
                Ok(Action::Nothing)
            }
            _ => {
                let is_label = !is_reserved(&word)
                    && self.tokens.get(self.next + 1).is_some_and(|t| t.kind == Kind::Sign(":"));
                if is_label {
                    self.advance();
                    self.advance();
                    return Ok(Action::Label(word, self.statement()?.into()));
                }
                let value = self.expression()?;
                self.end_statement()?;
                Ok(Action::Expression(value))
            }
        }
    }

    fn for_loop(&mut self) -> Parsed<Action> {
        let each = self.take_word("each");
        self.expect("(")?;
        let at = self.at();
        let mut start = None;
        if !self.is(";") {
            self.no_in = true;
            let kind = if self.is_word("var") || self.is_word("const") {
                self.variables()
            } else {
                self.expression().map(Action::Expression)
            };
            self.no_in = false;
            start = Some(Statement { at, kind: kind? });
        }
        if self.take_word("in") {
            let target = match start.map(|s| s.kind) {
                Some(Action::Variables(list)) if list.len() == 1 && list[0].value.is_none() => {
                    node(at, Expr::Name(list[0].name.clone()))
                }
                Some(Action::Expression(target)) if is_target(&target) => target,
                _ => return Err(Fault { at, message: "this loop needs one variable before 'in'".into() }),
            };
            let object = self.expression()?;
            self.expect(")")?;
            return Ok(Action::ForIn { each, target, object, body: self.statement()?.into() });
        }
        self.expect(";")?;
        let test = if self.is(";") { None } else { Some(self.expression()?) };
        self.expect(";")?;
        let next = if self.is(")") { None } else { Some(self.expression()?) };
        self.expect(")")?;
        Ok(Action::For { start: start.map(Box::new), test, next, body: self.statement()?.into() })
    }

    fn try_block(&mut self) -> Parsed<Action> {
        let body = self.block()?;
        let mut catches = Vec::new();
        while self.take_word("catch") {
            self.expect("(")?;
            let name = self.name()?;
            let kind = self.kind_after_colon()?;
            self.expect(")")?;
            catches.push(Catch { name, kind, body: self.block()? });
        }
        let finally = if self.take_word("finally") { Some(self.block()?) } else { None };
        if catches.is_empty() && finally.is_none() {
            return self.fail("'try' needs a 'catch' or 'finally' after it");
        }
        Ok(Action::Try { body, catches, finally })
    }

    fn switch(&mut self) -> Parsed<Action> {
        let value = self.condition()?;
        self.expect("{")?;
        let mut cases = Vec::new();
        while !self.take("}") {
            let test = if self.take_word("default") {
                None
            } else {
                self.expect_word("case")?;
                Some(self.expression()?)
            };
            self.expect(":")?;
            let mut body = Vec::new();
            while !self.is_word("case") && !self.is_word("default") && !self.is("}") {
                if self.token().kind == Kind::End {
                    return self.fail("this switch has no closing '}'");
                }
                body.push(self.statement()?);
            }
            cases.push((test, body));
        }
        Ok(Action::Switch(value, cases))
    }

    // ----- Expressions -----

    fn expression(&mut self) -> Parsed<Node> {
        let mut first = self.assignment()?;
        while self.is(",") {
            let at = self.at();
            self.advance();
            first = node(at, Expr::Comma(first.into(), self.assignment()?.into()));
        }
        Ok(first)
    }

    fn assignment(&mut self) -> Parsed<Node> {
        self.deeper(Self::assignment_here)
    }

    fn assignment_here(&mut self) -> Parsed<Node> {
        let target = self.binary(1)?;
        let at = self.at();
        if self.take("?") {
            let no_in = std::mem::take(&mut self.no_in);
            let yes = self.assignment()?;
            self.no_in = no_in;
            self.expect(":")?;
            let no = self.assignment()?;
            return Ok(node(at, Expr::Choice(target.into(), yes.into(), no.into())));
        }
        let Kind::Sign(sign) = self.token().kind else { return Ok(target) };
        let assigns = sign.ends_with('=') && strength(sign).is_none();
        if !assigns {
            return Ok(target);
        }
        if !is_target(&target) {
            return self.fail("only variables and properties can be given a value");
        }
        self.advance();
        let value = self.assignment()?;
        Ok(node(at, Expr::Assign(&sign[..sign.len() - 1], target.into(), value.into())))
    }

    fn operator(&self) -> Option<&'static str> {
        match &self.token().kind {
            Kind::Sign(sign) => Some(sign),
            Kind::Word(word) => {
                let words = ["is", "as", "instanceof", "in"];
                let found = words.into_iter().find(|w| *w == word.as_str())?;
                (found != "in" || !self.no_in).then_some(found)
            }
            _ => None,
        }
    }

    fn binary(&mut self, weakest: u8) -> Parsed<Node> {
        let mut left = self.unary()?;
        while let Some(sign) = self.operator()
            && let Some(strength) = strength(sign).filter(|s| *s >= weakest)
        {
            let at = self.at();
            self.advance();
            let right = self.deeper(|p| p.binary(strength + 1))?;
            left = node(at, Expr::Binary(sign, left.into(), right.into()));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Node> {
        let at = self.at();
        let sign = match &self.token().kind {
            Kind::Sign(sign @ ("-" | "+" | "!" | "~" | "++" | "--")) => *sign,
            Kind::Word(word) => match word.as_str() {
                "typeof" => "typeof",
                "delete" => "delete",
                "void" => "void",
                _ => return self.postfix(),
            },
            _ => return self.postfix(),
        };
        self.advance();
        let value = self.deeper(Self::unary)?;
        if matches!(sign, "++" | "--") {
            if !is_target(&value) {
                return Err(Fault { at, message: format!("'{sign}' needs a variable or property") });
            }
            return Ok(node(at, Expr::Step { up: sign == "++", before: true, target: value.into() }));
        }
        if let (Expr::Number(number), "-") = (&value.kind, sign) {
            return Ok(node(at, Expr::Number(-number)));
        }
        Ok(node(at, Expr::Unary(sign, value.into())))
    }

    fn postfix(&mut self) -> Parsed<Node> {
        let value = self.member_access()?;
        if (self.is("++") || self.is("--")) && !self.token().starts_line {
            let at = self.at();
            if !is_target(&value) {
                return self.fail("this needs a variable or property before it");
            }
            let up = self.is("++");
            self.advance();
            return Ok(node(at, Expr::Step { up, before: false, target: value.into() }));
        }
        Ok(value)
    }

    fn arguments(&mut self) -> Parsed<Vec<Node>> {
        self.expect("(")?;
        self.list(")")
    }

    /// Values up to a closing sign.
    fn list(&mut self, end: &str) -> Parsed<Vec<Node>> {
        let no_in = std::mem::take(&mut self.no_in);
        let mut out = Vec::new();
        while !self.take(end) {
            out.push(self.assignment()?);
            if !self.is(end) {
                self.expect(",")?;
            }
        }
        self.no_in = no_in;
        Ok(out)
    }

    /// The name after a dot, which can be any word.
    fn member_name(&mut self) -> Parsed<String> {
        match self.token().kind.clone() {
            Kind::Word(word) => {
                self.advance();
                Ok(word)
            }
            Kind::Sign("@" | "(" | "*") => self.fail("this XML syntax is not supported yet"),
            _ => self.fail(format!("expected a name but found {}", self.found())),
        }
    }

    /// What comes after a dot: a name, with a namespace in front of it or not.
    fn property(&mut self, at: usize, object: Node) -> Parsed<Node> {
        let name = self.member_name()?;
        if self.is("::") {
            return self.qualified(at, Some(object.into()), name);
        }
        Ok(node(at, Expr::Member(object.into(), name)))
    }

    /// What comes after the namespace of a name.
    fn qualified(&mut self, at: usize, object: Option<Box<Node>>, space: String) -> Parsed<Node> {
        self.expect("::")?;
        let key = if self.take("[") {
            let no_in = std::mem::take(&mut self.no_in);
            let value = self.expression()?;
            self.no_in = no_in;
            self.expect("]")?;
            Key::Value(value.into())
        } else {
            Key::Word(self.member_name()?)
        };
        Ok(node(at, Expr::Qualified(object, space, key)))
    }

    fn member_access(&mut self) -> Parsed<Node> {
        let mut value = if self.is_word("new") { self.new_object()? } else { self.primary()? };
        loop {
            let at = self.at();
            if self.take(".") {
                value = self.property(at, value)?;
            } else if self.take("[") {
                let no_in = std::mem::take(&mut self.no_in);
                let index = self.expression()?;
                self.no_in = no_in;
                self.expect("]")?;
                value = node(at, Expr::Index(value.into(), index.into()));
            } else if self.is("(") {
                let arguments = self.arguments()?;
                if matches!(value.kind, Expr::Super) {
                    self.facts().calls_super = true;
                }
                value = node(at, Expr::Call(value.into(), arguments));
            } else if self.is("..") {
                return self.fail("this XML syntax is not supported yet");
            } else {
                if matches!(value.kind, Expr::Super) {
                    return self.fail("'super' needs '(' or '.' after it");
                }
                return Ok(value);
            }
        }
    }

    fn new_object(&mut self) -> Parsed<Node> {
        let at = self.at();
        self.advance();
        if self.take("<") {
            let kind = self.kind()?;
            self.close_angle()?;
            self.expect("[")?;
            return Ok(node(at, Expr::VectorOf(kind, self.list("]")?)));
        }
        let mut class =
            if self.is_word("new") { self.deeper(Self::new_object)? } else { self.primary()? };
        loop {
            let at = self.at();
            if self.take(".") {
                class = self.property(at, class)?;
            } else if self.take("[") {
                let index = self.expression()?;
                self.expect("]")?;
                class = node(at, Expr::Index(class.into(), index.into()));
            } else {
                break;
            }
        }
        let arguments = if self.is("(") { self.arguments()? } else { Vec::new() };
        Ok(node(at, Expr::New(class.into(), arguments)))
    }

    fn primary(&mut self) -> Parsed<Node> {
        let token = self.token().clone();
        let at = token.at;
        let kind = match token.kind {
            Kind::Number(value) => Expr::Number(value),
            Kind::Text(text) => Expr::Text(text),
            Kind::Regex(pattern, flags) => Expr::Regex(pattern, flags),
            Kind::Sign("(") => {
                self.advance();
                let no_in = std::mem::take(&mut self.no_in);
                let value = self.expression()?;
                self.no_in = no_in;
                self.expect(")")?;
                return Ok(value);
            }
            Kind::Sign("[") => {
                self.advance();
                return self.array(at);
            }
            Kind::Sign("{") => {
                self.advance();
                return self.object(at);
            }
            Kind::Word(word) => match word.as_str() {
                "true" => Expr::Bool(true),
                "false" => Expr::Bool(false),
                "null" => Expr::Null,
                "this" => Expr::This,
                "super" => Expr::Super,
                "function" => {
                    self.advance();
                    let name = if self.is("(") { String::new() } else { self.name()? };
                    let function = self.function(at, name)?;
                    self.facts().shares_variables = true;
                    return Ok(node(at, Expr::Function(function.into())));
                }
                "Vector" if self.tokens.get(self.next + 1).is_some_and(|t| t.kind == Kind::Sign(".<")) => {
                    let Type::Vector(inner) = self.kind()? else { return self.fail("expected a type") };
                    return Ok(node(at, Expr::Vector(*inner)));
                }
                _ if self.tokens.get(self.next + 1).is_some_and(|t| t.kind == Kind::Sign("::")) => {
                    self.advance();
                    return self.qualified(at, None, word);
                }
                _ => {
                    if word == "arguments" {
                        self.facts().uses_arguments = true;
                    }
                    return Ok(node(at, Expr::Name(self.name()?)));
                }
            },
            _ => return self.fail(format!("expected a value but found {}", self.found())),
        };
        self.advance();
        Ok(node(at, kind))
    }

    fn array(&mut self, at: usize) -> Parsed<Node> {
        let no_in = std::mem::take(&mut self.no_in);
        let mut items = Vec::new();
        while !self.take("]") {
            if self.is(",") {
                // Nothing between two commas.
                let nothing = node(self.at(), Expr::Number(0.0));
                items.push(node(self.at(), Expr::Unary("void", nothing.into())));
            } else {
                items.push(self.assignment()?);
            }
            if !self.is("]") {
                self.expect(",")?;
            }
        }
        self.no_in = no_in;
        Ok(node(at, Expr::Array(items)))
    }

    fn object(&mut self, at: usize) -> Parsed<Node> {
        let no_in = std::mem::take(&mut self.no_in);
        let mut items = Vec::new();
        while !self.take("}") {
            let name = match self.advance().kind {
                Kind::Word(name) | Kind::Text(name) => name,
                Kind::Number(number) => number.to_string(),
                _ => return self.fail("expected a name"),
            };
            self.expect(":")?;
            items.push((name, self.assignment()?));
            if !self.is("}") {
                self.expect(",")?;
            }
        }
        self.no_in = no_in;
        Ok(node(at, Expr::Object(items)))
    }
}

/// True for what can be given a value.
fn is_target(node: &Node) -> bool {
    matches!(node.kind, Expr::Name(_) | Expr::Member(..) | Expr::Index(..) | Expr::Qualified(..))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fails(text: &str, message: &str) {
        let fault = parse(text).expect_err(text);
        assert!(fault.message.contains(message), "{text}: {}", fault.message);
    }

    #[test]
    fn statements_end_with_lines() {
        let file = parse("var a = 1\nvar b = a\n++b\nif (a) b\nelse a").unwrap();
        assert_eq!(file.statements.len(), 4);
        fails("var a = 1 var b", "expected ';'");
    }

    #[test]
    fn types_can_nest() {
        let file = parse("var a:Vector.<Vector.<int>>= null; var b:*=5;").unwrap();
        let inner = Type::Vector(Type::Name("int".into()).into());
        assert_eq!(file.variables[0].item.1, Type::Vector(inner.into()));
        assert_eq!(file.variables[1].item.1, Type::Any);
    }

    #[test]
    fn mistakes_are_explained() {
        fails("class A {", "no closing");
        fails("1 = 2", "only variables");
        fails("try {}", "'catch' or 'finally'");
        fails("class A { function b():void; }", "no code");
    }

    #[test]
    fn broken_source_never_crashes() {
        let text = "package a { [SWF(width=\"9\")] public class B extends C { private var d:Vector.<int> = new <int>[1]; \
            function get e():int { for each (var f in g) { switch (f) { case 1: break } } with (h) { i::j = k.l::[m] } return a ? b : c / /d/g } n var o; } namespace n = 'p'; use namespace n; }";
        for end in 0..text.len() {
            let _ = parse(&text[..end]);
            let _ = parse(&format!("{}{}", &text[..end], &text[(end + 3).min(text.len())..]));
        }
    }
}
