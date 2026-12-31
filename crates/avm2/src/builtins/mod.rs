//! Classes and functions of the core language.

pub mod amf;
pub mod array;
pub mod bytes;
mod date;
mod describe;
mod json;
mod number;
mod regexp;
mod string;
pub mod xml;

use std::rc::Rc;

use crate::value::{Key, Str, Value};
use crate::vm::{AS3, Kind, Native, PropName, Res, Throw, Vm};

pub fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or_default()
}

pub fn key(text: &str) -> Key {
    Key::Str(Str::new(text))
}

pub fn number_arg(vm: &mut Vm, args: &[Value], index: usize, default: f64) -> Res<f64> {
    match args.get(index) {
        Some(value) => vm.to_number(value),
        None => Ok(default),
    }
}

pub fn int_arg(vm: &mut Vm, args: &[Value], index: usize, default: i32) -> Res<i32> {
    match args.get(index) {
        Some(value) => vm.to_i32(value),
        None => Ok(default),
    }
}

pub fn text_arg(vm: &mut Vm, args: &[Value], index: usize) -> Res<Str> {
    vm.to_str(&arg(args, index))
}

pub fn nothing(_: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    Ok(Value::Undefined)
}

/// Resolves a relative position such as the arguments of `slice`.
pub fn relative(position: f64, length: usize) -> usize {
    if position.is_nan() {
        return 0;
    }
    let length = length as f64;
    let position = position.trunc();
    (if position < 0.0 { (length + position).max(0.0) } else { position.min(length) }) as usize
}

pub fn escape_xml(text: &str, attribute: bool) -> Value {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '&' => out.push_str("&amp;"),
            '>' if !attribute => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#xA;"),
            '\r' if attribute => out.push_str("&#xD;"),
            '\t' if attribute => out.push_str("&#x9;"),
            c => out.push(c),
        }
    }
    Value::from(out)
}

pub fn register(vm: &mut Vm) {
    // Object, Class and Function refer to each other, so patch the first ones
    // once all three exist.
    vm.core.object = vm
        .define("", "Object", "")
        .dynamic()
        .construct(object_new)
        .call(object_new)
        .method_in(AS3, "hasOwnProperty", has_own_property)
        .method_in(AS3, "isPrototypeOf", is_prototype_of)
        .method_in(AS3, "propertyIsEnumerable", is_enumerable)
        .build();
    vm.core.class = vm.define("", "Class", "Object").getter("prototype", class_prototype).build();
    vm.core.function = vm
        .define("", "Function", "Object")
        .dynamic()
        .getter("length", function_length)
        .method_in(AS3, "call", function_call)
        .method_in(AS3, "apply", function_apply)
        .build();
    let class_table = vm.class(vm.core.class).instance.clone();
    let class_prototype = vm.class(vm.core.class).prototype;
    for class in [vm.core.object, vm.core.class, vm.core.function] {
        let object = vm.class(class).object;
        let object = vm.get_mut(object);
        object.proto = Some(class_prototype);
        if object.vt.class != vm_class(&class_table) {
            object.set_vtable(class_table.clone());
            object.slots.clear();
        }
    }
    for (class, methods) in [
        (
            vm.core.object,
            &[
                ("hasOwnProperty", has_own_property as crate::vm::NativeFn),
                ("isPrototypeOf", is_prototype_of),
                ("propertyIsEnumerable", is_enumerable),
                ("setPropertyIsEnumerable", set_enumerable),
                ("toString", object_to_string),
                ("toLocaleString", object_to_string),
                ("valueOf", value_of),
            ][..],
        ),
        (
            vm.core.function,
            &[
                ("call", function_call as crate::vm::NativeFn),
                ("apply", function_apply),
                ("toString", function_to_string),
            ][..],
        ),
    ] {
        let prototype = vm.class(class).prototype;
        for (name, code) in methods {
            let function = vm.native_function(name, *code);
            vm.get_mut(prototype).table_mut().set_hidden(key(name), function);
        }
    }

    vm.core.boolean = vm
        .define("", "Boolean", "Object")
        .construct(to_boolean)
        .call(to_boolean)
        .method("toString", primitive_to_string)
        .method("valueOf", value_of)
        .build();
    vm.core.namespace = vm
        .define("", "Namespace", "Object")
        .construct(namespace_new)
        .call(namespace_new)
        .getter("uri", namespace_uri)
        .getter("prefix", namespace_prefix)
        .proto("toString", namespace_uri)
        .proto("valueOf", namespace_uri)
        .build();
    vm.core.qname = vm
        .define("", "QName", "Object")
        .construct(qname_new)
        .call(qname_new)
        .getter("uri", qname_uri)
        .getter("localName", qname_local)
        .proto("toString", qname_to_string)
        .proto("valueOf", value_of)
        .build();
    vm.core.global = vm.define("", "global", "Object").dynamic().build();
    number::register(vm);
    string::register(vm);
    array::register(vm);
    regexp::register(vm);
    date::register(vm);
    json::register(vm);
    bytes::register(vm);
    xml::register(vm);
    register_errors(vm);
    vm.define("flash.utils", "Dictionary", "Object")
        .dynamic()
        .alloc(|| Native::Dictionary)
        .init(nothing)
        .build();
    vm.define("flash.utils", "Proxy", "Object").build();
}

fn vm_class(table: &crate::vm::VTable) -> crate::vm::ClassId {
    table.class
}

/// Package, name and code.
pub type Function = (&'static str, &'static str, crate::vm::NativeFn);

/// Global functions, to be published together with those of the player.
pub const FUNCTIONS: &[Function] = &[
    ("flash.utils", "describeType", describe::describe_type),
    ("flash.net", "registerClassAlias", amf::register_alias),
    ("flash.net", "getClassByAlias", amf::class_by_alias),
    ("", "isXMLName", xml::is_xml_name),
    ("", "trace", trace),
    ("", "parseInt", number::parse_int),
    ("", "parseFloat", number::parse_float),
    ("", "isNaN", number::is_nan),
    ("", "isFinite", number::is_finite),
    ("", "escape", string::escape),
    ("", "unescape", string::unescape),
    ("", "encodeURI", string::encode_uri),
    ("", "encodeURIComponent", string::encode_uri_component),
    ("", "decodeURI", string::decode_uri),
    ("", "decodeURIComponent", string::decode_uri_component),
    ("flash.utils", "getTimer", get_timer),
    ("flash.utils", "getQualifiedClassName", qualified_class_name),
    ("flash.utils", "getQualifiedSuperclassName", qualified_superclass_name),
    ("flash.utils", "getDefinitionByName", definition_by_name),
    ("avmplus", "getQualifiedClassName", qualified_class_name),
];

pub fn constants(vm: &mut Vm) -> [(&'static str, &'static str, Value); 5] {
    let mut namespace = |uri: &str| {
        let native = Native::Namespace(None, Str::new(uri));
        Value::Object(vm.alloc_with(vm.core.namespace, native))
    };
    [
        ("", "NaN", Value::Number(f64::NAN)),
        ("", "Infinity", Value::Number(f64::INFINITY)),
        ("", "undefined", Value::Undefined),
        ("", "AS3", namespace(crate::vm::AS3_URI)),
        ("flash.utils", "flash_proxy", namespace(crate::vm::PROXY_URI)),
    ]
}

fn trace(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let mut parts = Vec::new();
    for value in args {
        parts.push(vm.to_str(value)?.to_string());
    }
    vm.output.push(parts.join(" "));
    Ok(Value::Undefined)
}

fn get_timer(vm: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    Ok(Value::Int(vm.start.elapsed().as_millis() as i32))
}

fn qualified_class_name(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let value = arg(args, 0);
    if value.is_nothing() {
        return Ok(Value::str(if matches!(value, Value::Null) { "null" } else { "void" }));
    }
    let class = vm.class_id(&value).or_else(|| vm.class_of(&value));
    Ok(class.map_or(Value::Null, |c| Value::from(vm.qualified_name(c))))
}

fn qualified_superclass_name(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let value = arg(args, 0);
    let class = vm.class_id(&value).or_else(|| vm.class_of(&value));
    let base = class.and_then(|c| vm.class(c).base);
    Ok(base.map_or(Value::Null, |c| Value::from(vm.qualified_name(c))))
}

fn definition_by_name(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let name = text_arg(vm, args, 0)?;
    // The caller's own domain first, then any other file that knows the name.
    let own = vm.current_domain;
    for domain in std::iter::once(own).chain((0..vm.domain_count()).rev()) {
        if let Some(value) = vm.find_class(domain, &name)? {
            return Ok(value);
        }
    }
    Err(vm.error("ReferenceError", 1065, &format!("Variable {} is not defined.", &*name)))
}

// ----- Object, Class and Function -----

fn object_new(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    match args.first() {
        Some(value) if !value.is_nothing() => Ok(value.clone()),
        _ => Ok(Value::Object(vm.new_object())),
    }
}

fn own_name(vm: &mut Vm, args: &[Value]) -> Res<PropName> {
    let key = vm.to_key(&arg(args, 0))?;
    Ok(PropName::new(Rc::new([crate::vm::PUBLIC]), key))
}

fn has_own_property(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    if let (Value::Object(target), Some(Value::Object(k))) = (this, args.first())
        && matches!(vm.get(*target).native, Native::Dictionary)
    {
        let has = vm.get(*target).table.as_ref().is_some_and(|t| t.has(&Key::Object(*k)));
        return Ok(has.into());
    }
    let name = own_name(vm, args)?;
    Ok(vm.has_own(this, &name).into())
}

fn is_enumerable(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let name = own_name(vm, args)?;
    let Value::Object(o) = this else { return Ok(false.into()) };
    let object = vm.get(*o);
    if let (Native::Array(items), Key::Index(i)) = (&object.native, &name.key)
        && let Some(item) = items.get(*i as usize)
    {
        return Ok(item.is_some().into());
    }
    Ok(object.table.as_ref().is_some_and(|t| t.is_enumerable(&name.key)).into())
}

fn set_enumerable(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let name = own_name(vm, args)?;
    let enumerable = args.get(1).is_none_or(Value::to_bool);
    if let Value::Object(o) = this {
        vm.get_mut(*o).table_mut().set_enumerable(&name.key, enumerable);
    }
    Ok(Value::Undefined)
}

fn is_prototype_of(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut current = args.first().and_then(Value::object).and_then(|o| vm.get(o).proto);
    while let Some(o) = current {
        if Some(o) == this.object() {
            return Ok(true.into());
        }
        current = vm.get(o).proto;
    }
    Ok(false.into())
}

pub fn object_to_string(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    if let Some(class) = vm.class_id(this) {
        return Ok(Value::from(format!("[class {}]", &*vm.class(class).name)));
    }
    let name = vm.class_of(this).map(|c| vm.class(c).name.clone());
    Ok(Value::from(format!("[object {}]", name.as_deref().unwrap_or("null"))))
}

fn value_of(_: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(this.clone())
}

fn primitive_to_string(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    if this.object().is_some() {
        return object_to_string(vm, this, &[]);
    }
    Ok(vm.to_str(this)?.into())
}

fn to_boolean(_: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(arg(args, 0).to_bool().into())
}

fn class_prototype(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(vm.class_id(this).map_or(Value::Undefined, |c| Value::Object(vm.class(c).prototype)))
}

fn function_length(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    if let Value::Object(o) = this
        && let Native::Function(func, _) = &vm.get(*o).native
        && let crate::vm::Code::Abc(unit, method) = &func.code
    {
        return Ok(Value::Int(unit.abc.methods[*method as usize].params.len() as i32));
    }
    Ok(Value::Int(0))
}

fn function_call(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    vm.call_value(this, &arg(args, 0), args.get(1..).unwrap_or_default())
}

fn function_apply(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let list = match args.get(1) {
        Some(value) if !value.is_nothing() => match array::items(vm, value) {
            Some(items) => items,
            None => {
                return Err(vm.type_error(
                    1116,
                    "second argument to Function.prototype.apply must be an array.",
                ));
            }
        },
        _ => Vec::new(),
    };
    vm.call_value(this, &arg(args, 0), &list)
}

fn function_to_string(_: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    Ok(Value::str("function Function() {}"))
}

// ----- Namespace and QName -----

fn namespace_new(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let (prefix, uri) = match args {
        [] => (Some(Str::new("")), Str::new("")),
        [value] => {
            if let Value::Object(o) = value {
                match &vm.get(*o).native {
                    Native::Namespace(..) => return Ok(value.clone()),
                    Native::QName(uri, _) => (None, uri.clone().unwrap_or_else(|| Str::new(""))),
                    _ => (None, vm.to_str(value)?),
                }
            } else {
                let uri = vm.to_str(value)?;
                (uri.is_empty().then(|| Str::new("")), uri)
            }
        }
        [prefix, uri, ..] => {
            let uri = match uri {
                Value::Object(o) => match &vm.get(*o).native {
                    Native::QName(Some(uri), _) => uri.clone(),
                    _ => vm.to_str(&uri.clone())?,
                },
                _ => vm.to_str(uri)?,
            };
            let prefix = if prefix.is_nothing() { None } else { Some(vm.to_str(prefix)?) };
            if uri.is_empty() && prefix.as_ref().is_some_and(|p| !p.is_empty()) {
                let message = "Illegal prefix for no namespace.";
                return Err(vm.type_error(1098, message));
            }
            (prefix, uri)
        }
    };
    Ok(Value::Object(vm.alloc_with(vm.core.namespace, Native::Namespace(prefix, uri))))
}

fn namespace_uri(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::Namespace(_, uri)) => Value::Str(uri.clone()),
        _ => Value::str(""),
    })
}

fn namespace_prefix(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::Namespace(Some(prefix), _)) => Value::Str(prefix.clone()),
        _ => Value::Undefined,
    })
}

fn qname_new(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let local = args.last().cloned().unwrap_or_default();
    let mut uri = None;
    let mut name = None;
    if let Value::Object(o) = &local
        && let Native::QName(old_uri, old_name) = &vm.get(*o).native
    {
        if args.len() == 1 {
            return Ok(local);
        }
        uri = old_uri.clone();
        name = Some(old_name.clone());
    }
    let name = match name {
        Some(name) => name,
        None if matches!(local, Value::Undefined) => Str::new(""),
        None => vm.to_str(&local)?,
    };
    if args.len() > 1 {
        uri = match &args[0] {
            Value::Null => None,
            Value::Undefined => Some(Str::new("")),
            Value::Object(o) => match &vm.get(*o).native {
                Native::Namespace(_, uri) => Some(uri.clone()),
                Native::QName(uri, _) => uri.clone(),
                _ => Some(vm.to_str(&args[0])?),
            },
            value => Some(vm.to_str(value)?),
        };
    } else if &*name != "*" {
        uri = Some(uri.unwrap_or_else(|| Str::new("")));
    }
    Ok(Value::Object(vm.alloc_with(vm.core.qname, Native::QName(uri, name))))
}

fn qname_uri(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::QName(Some(uri), _)) => Value::Str(uri.clone()),
        _ => Value::Null,
    })
}

fn qname_local(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::QName(_, name)) => Value::Str(name.clone()),
        _ => Value::str(""),
    })
}

fn qname_to_string(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::QName(Some(uri), name)) if uri.is_empty() => Value::Str(name.clone()),
        Some(Native::QName(Some(uri), name)) => Value::from(format!("{}::{}", &**uri, &**name)),
        Some(Native::QName(None, name)) => Value::from(format!("*::{}", &**name)),
        _ => Value::str(""),
    })
}

// ----- Errors -----

fn register_errors(vm: &mut Vm) {
    vm.define("", "Error", "Object")
        .dynamic()
        .init(error_init)
        .call(error_call)
        .slot("message", Value::str(""), Kind::Any)
        .slot("name", Value::str("Error"), Kind::Any)
        .slot("errorID", Value::Int(0), Kind::Int)
        .method("getStackTrace", |_, _, _| Ok(Value::Null))
        .proto("toString", error_to_string)
        .build();
    for name in [
        "ArgumentError",
        "DefinitionError",
        "EvalError",
        "RangeError",
        "ReferenceError",
        "SecurityError",
        "SyntaxError",
        "TypeError",
        "URIError",
        "UninitializedError",
        "VerifyError",
    ] {
        vm.define("", name, "Error").dynamic().init(error_init).call(error_call).build();
    }
    for (name, base) in [
        ("IOError", "Error"),
        ("EOFError", "IOError"),
        ("IllegalOperationError", "Error"),
        ("InvalidSWFError", "Error"),
        ("MemoryError", "Error"),
        ("ScriptTimeoutError", "Error"),
        ("StackOverflowError", "Error"),
    ] {
        vm.define("flash.errors", name, base).dynamic().init(error_init).call(error_call).build();
    }
}

fn error_init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let message = match args.first() {
        Some(value) => Value::Str(vm.to_str(value)?),
        None => Value::str(""),
    };
    let id = int_arg(vm, args, 1, 0)?;
    // A script class that extends an error keeps the built in name.
    let mut class = vm.class_of(this);
    while let Some(id) = class {
        let info = vm.class(id);
        if info.init.as_ref().is_some_and(|f| matches!(f.code, crate::vm::Code::Native(_))) {
            break;
        }
        class = info.base;
    }
    let name = class.map_or(Str::new("Error"), |c| vm.class(c).name.clone());
    vm.set_property(this, &PropName::public("message"), message)?;
    vm.set_property(this, &PropName::public("name"), Value::Str(name))?;
    vm.set_property(this, &PropName::public("errorID"), Value::Int(id))?;
    Ok(Value::Undefined)
}

fn error_call(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    match vm.class_id(this) {
        Some(class) => vm.construct(class, args),
        None => Err(Throw::Fatal("broken error class".into())),
    }
}

fn error_to_string(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let name = vm.get_property(this, &PropName::public("name"))?;
    let message = vm.get_property(this, &PropName::public("message"))?;
    let (name, message) = (vm.to_str(&name)?, vm.to_str(&message)?);
    if message.is_empty() {
        return Ok(Value::Str(name));
    }
    Ok(Value::from(format!("{}: {}", &*name, &*message)))
}
