//! Compiles ActionScript 3 source to bytecode (ABC).
//!
//! It checks the grammar but not types: like Flash's compiler outside strict
//! mode, it leaves names it does not know for the player to look up.

mod abc;
mod code;
mod emit;
mod lexer;
mod parser;
mod tree;

use std::collections::HashSet;
use std::fmt;

pub use tree::Asset;

/// One file of source.
pub struct Source {
    pub name: String,
    pub text: String,
}

/// Something wrong in the source. Lines and columns start at 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}: {}", self.file, self.line, self.column, self.message)
    }
}

/// An error at a byte of a file.
#[derive(Debug)]
pub(crate) struct Fault {
    pub at: usize,
    pub message: String,
}

type Parsed<T> = Result<T, Fault>;

fn problem(source: &Source, fault: Fault) -> Problem {
    let before = source.text.get(..fault.at).unwrap_or(&source.text);
    let start = before.rfind('\n').map_or(0, |n| n + 1);
    Problem {
        file: source.name.clone(),
        line: before.matches('\n').count() + 1,
        column: before[start..].chars().count() + 1,
        message: fault.message,
    }
}

/// Compiles files that belong together. The code of the first one runs when the
/// result is loaded. Classes in the others are set up once something uses them.
pub fn compile(sources: &[Source]) -> Result<Vec<u8>, Vec<Problem>> {
    with_deep_stack(|| compile_here(sources))
}

/// Nested code needs more stack than some threads have.
fn with_deep_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(256 * 1024 * 1024).spawn_scoped(scope, work);
        match thread.expect("a thread can start").join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

fn compile_here(sources: &[Source]) -> Result<Vec<u8>, Vec<Problem>> {
    let mut files = Vec::new();
    let mut problems = Vec::new();
    for source in sources {
        match parser::parse(&source.text) {
            Ok(file) => files.push(file),
            Err(fault) => problems.push(problem(source, fault)),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let names: Vec<_> = sources.iter().zip(&files).map(|(s, f)| (s.name.as_str(), s.text.as_str(), f)).collect();
    emit::program(&names).map_err(|faults| {
        faults.into_iter().map(|(file, fault)| problem(&sources[file], fault)).collect()
    })
}

/// What a file needs to know about before it can be compiled with others.
#[derive(Debug, Default)]
pub struct Outline {
    /// Package and name of its first public class.
    pub class: Option<String>,
    /// True if that class extends another one.
    pub has_base: bool,
    pub package: String,
    /// Such as `flash.display.Sprite` or `flash.display.*`.
    pub imports: Vec<String>,
    /// Every word in the file, to find classes used without an import.
    pub words: HashSet<String>,
    /// Settings from `[SWF(width="640", ...)]`.
    pub settings: Vec<(String, String)>,
    pub embeds: Vec<Embed>,
}

/// A file that has to be in the game too.
#[derive(Debug)]
pub struct Embed {
    /// Package and name of the class that stands for it.
    pub class: String,
    /// Its path, from the folder of the source file.
    pub source: String,
    pub kind: Asset,
    /// Everything in the brackets, such as `fontName`.
    pub options: Vec<(String, String)>,
    /// Where it was asked for, with an empty message.
    pub place: Problem,
}

pub fn outline(source: &Source) -> Result<Outline, Problem> {
    with_deep_stack(|| outline_here(source))
}

fn outline_here(source: &Source) -> Result<Outline, Problem> {
    let file = parser::parse(&source.text).map_err(|fault| problem(source, fault))?;
    let words = lexer::words(&source.text);
    let mut classes = file.classes.iter().filter(|c| !c.is_made);
    let class = classes.clone().find(|c| c.in_package).or_else(|| classes.next());
    let has_base = class.is_some_and(|c| c.base.is_some());
    let class = class.map(|c| {
        if c.in_package && !file.package.is_empty() {
            format!("{}.{}", file.package, c.name)
        } else {
            c.name.clone()
        }
    });
    let embeds = file.embeds.into_iter().map(|e| Embed {
        class: e.class,
        source: e.source,
        kind: e.kind,
        options: e.options,
        place: problem(source, Fault { at: e.at, message: String::new() }),
    });
    let embeds = embeds.collect();
    Ok(Outline { class, has_base, package: file.package, imports: file.imports, words, settings: file.settings, embeds })
}
