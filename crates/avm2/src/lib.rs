//! ActionScript 3 engine. Knows the language and its core classes. Display,
//! sound and other player features are registered by the crate that uses it.

mod abc;
pub mod builtins;
mod interp;
mod lower;
pub mod value;
pub mod vm;

pub use value::{Key, Obj, Str, Value};
pub use vm::{Kind, Native, NativeFn, PropName, Res, Throw, Vm};
