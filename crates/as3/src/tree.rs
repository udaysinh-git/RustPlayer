//! What the parser makes of source.

use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    /// `*`, or nothing given.
    Any,
    Void,
    /// With the package in front if it was written there.
    Name(String),
    Vector(Box<Type>),
}

#[derive(Debug)]
pub struct Node {
    pub at: usize,
    pub kind: Expr,
}

#[derive(Debug)]
pub enum Expr {
    Number(f64),
    Text(String),
    Bool(bool),
    Null,
    This,
    Super,
    Regex(String, String),
    Array(Vec<Node>),
    Object(Vec<(String, Node)>),
    Name(String),
    Member(Box<Node>, String),
    Index(Box<Node>, Box<Node>),
    /// `object.space::name`, or `space::name` alone.
    Qualified(Option<Box<Node>>, String, Key),
    Call(Box<Node>, Vec<Node>),
    New(Box<Node>, Vec<Node>),
    /// `Vector.<T>`
    Vector(Type),
    /// `new <T>[a, b]`
    VectorOf(Type, Vec<Node>),
    Unary(&'static str, Box<Node>),
    /// `++` and `--`
    Step { up: bool, before: bool, target: Box<Node> },
    Binary(&'static str, Box<Node>, Box<Node>),
    Choice(Box<Node>, Box<Node>, Box<Node>),
    /// The operator is empty for a plain `=`.
    Assign(&'static str, Box<Node>, Box<Node>),
    Function(Rc<Function>),
    Comma(Box<Node>, Box<Node>),
}

/// The last part of a name with a namespace.
#[derive(Debug)]
pub enum Key {
    Word(String),
    /// `space::[value]`
    Value(Box<Node>),
}

#[derive(Debug)]
pub struct Statement {
    pub at: usize,
    pub kind: Action,
}

#[derive(Debug)]
pub struct Variable {
    pub at: usize,
    pub name: String,
    pub kind: Type,
    pub value: Option<Node>,
}

#[derive(Debug)]
pub struct Catch {
    pub name: String,
    pub kind: Type,
    pub body: Vec<Statement>,
}

#[derive(Debug)]
pub enum Action {
    Expression(Node),
    Variables(Vec<Variable>),
    Block(Vec<Statement>),
    If(Node, Box<Statement>, Option<Box<Statement>>),
    While(Node, Box<Statement>),
    Do(Box<Statement>, Node),
    For { start: Option<Box<Statement>>, test: Option<Node>, next: Option<Node>, body: Box<Statement> },
    ForIn { each: bool, target: Node, object: Node, body: Box<Statement> },
    Return(Option<Node>),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(Node),
    Try { body: Vec<Statement>, catches: Vec<Catch>, finally: Option<Vec<Statement>> },
    /// `None` marks the default case.
    Switch(Node, Vec<(Option<Node>, Vec<Statement>)>),
    Label(String, Box<Statement>),
    With(Node, Box<Statement>),
    Nothing,
}

#[derive(Debug)]
pub struct Parameter {
    pub name: String,
    pub kind: Type,
    pub default: Option<Node>,
}

/// Facts about the code in a function, not counting functions inside it.
#[derive(Debug, Default)]
pub struct Facts {
    pub variables: Vec<(String, Type)>,
    /// Named functions, which exist from the start.
    pub functions: Vec<Rc<Function>>,
    /// Code elsewhere has to find its variables: it has functions or `with`.
    pub shares_variables: bool,
    pub uses_arguments: bool,
    pub calls_super: bool,
}

#[derive(Debug)]
pub struct Function {
    pub at: usize,
    pub name: String,
    pub parameters: Vec<Parameter>,
    pub rest: Option<String>,
    pub result: Type,
    /// `None` in interfaces and for native functions.
    pub body: Option<Vec<Statement>>,
    pub facts: Facts,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Internal,
    Public,
    Protected,
    Private,
}

#[derive(Debug, Clone, Default)]
pub struct Attributes {
    pub access: Access,
    /// A namespace in place of `public` and the like.
    pub space: Option<String>,
    pub is_static: bool,
    pub is_final: bool,
    pub is_override: bool,
    pub is_dynamic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accessor {
    None,
    Get,
    Set,
}

#[derive(Debug)]
pub enum Member {
    Variable { attributes: Attributes, constant: bool, variable: Variable },
    Function { attributes: Attributes, accessor: Accessor, function: Rc<Function> },
    /// Runs when the class is created.
    Statement(Statement),
}

#[derive(Debug)]
pub struct Class {
    pub at: usize,
    pub name: String,
    pub attributes: Attributes,
    pub in_package: bool,
    pub is_interface: bool,
    /// It is not in the source, but stands for an embedded file.
    pub is_made: bool,
    pub base: Option<String>,
    pub interfaces: Vec<String>,
    pub members: Vec<Member>,
    /// About the statements among the members.
    pub facts: Facts,
}

/// A function or variable outside of classes.
#[derive(Debug)]
pub struct Global<T> {
    pub attributes: Attributes,
    pub in_package: bool,
    pub item: T,
}

#[derive(Debug, Clone)]
pub enum Address {
    /// None was given, so it differs from all others.
    Own,
    Text(String),
    /// The same as another namespace.
    Like(String),
}

/// What to make of an embedded file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asset {
    Data,
    Picture,
    Sound,
    Font,
}

/// A file that belongs in the game, from `[Embed(source="ball.png")]`.
#[derive(Debug)]
pub struct Embed {
    pub at: usize,
    /// Package and name of the class that stands for it.
    pub class: String,
    pub source: String,
    pub kind: Asset,
    pub options: Vec<(String, String)>,
}

/// `namespace name = "address"`
#[derive(Debug)]
pub struct Space {
    pub at: usize,
    pub name: String,
    pub address: Address,
}

#[derive(Debug, Default)]
pub struct File {
    pub package: String,
    pub imports: Vec<String>,
    pub spaces: Vec<Global<Space>>,
    /// Namespaces from `use namespace`.
    pub opened: Vec<(usize, String)>,
    pub classes: Vec<Class>,
    pub functions: Vec<Global<Rc<Function>>>,
    pub variables: Vec<Global<(String, Type, bool)>>,
    pub statements: Vec<Statement>,
    pub settings: Vec<(String, String)>,
    pub embeds: Vec<Embed>,
}
