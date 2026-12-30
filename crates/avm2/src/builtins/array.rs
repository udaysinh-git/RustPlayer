//! Array and Vector. Most methods work on both.

use std::cmp::Ordering;

use super::{arg, int_arg, number_arg, relative};
use crate::value::{Key, Str, Value};
use crate::vm::{Builder, Kind, Native, PropName, Res, Vector, Vm};

const MAX_LENGTH: usize = 1 << 26;

pub fn register(vm: &mut Vm) {
    vm.core.array = shared(vm.define("", "Array", "Object").dynamic())
        .alloc(|| Native::Array(Vec::new()))
        .init(array_init)
        .call(|vm, _, args| vm.construct(vm.core.array, args))
        .accessor("length", length, set_length)
        .method("sortOn", sort_on)
        .method("unshift", unshift)
        .constant("CASEINSENSITIVE", 1u32)
        .constant("DESCENDING", 2u32)
        .constant("UNIQUESORT", 4u32)
        .constant("RETURNINDEXEDARRAY", 8u32)
        .constant("NUMERIC", 16u32)
        .build();
    vm.core.vector = shared(vm.define("__AS3__.vec", "Vector", "Object"))
        .alloc(|| {
            Native::Vector(Box::new(Vector { items: Vec::new(), fixed: false, kind: Kind::Any }))
        })
        .init(vector_init)
        .accessor("length", length, set_length)
        .accessor("fixed", fixed, set_fixed)
        .method("unshift", unshift)
        .build();
}

fn shared(builder: Builder<'_>) -> Builder<'_> {
    builder
        .method("concat", concat)
        .method("every", every)
        .method("filter", filter)
        .method("forEach", for_each)
        .method("indexOf", index_of)
        .method("insertAt", insert_at)
        .method("join", join)
        .method("lastIndexOf", last_index_of)
        .method("map", map)
        .method("pop", pop)
        .method("push", push)
        .method("removeAt", remove_at)
        .method("reverse", reverse)
        .method("shift", shift)
        .method("slice", slice)
        .method("some", some)
        .method("sort", sort)
        .method("splice", splice)
        .proto("toString", |vm, this, _| join(vm, this, &[]))
        .proto("toLocaleString", |vm, this, _| join(vm, this, &[]))
}

/// Copies out the items of an Array or Vector. Gaps read as undefined.
pub fn items(vm: &Vm, value: &Value) -> Option<Vec<Value>> {
    match &vm.get(value.object()?).native {
        Native::Array(items) => Some(items.iter().map(|v| v.clone().unwrap_or_default()).collect()),
        Native::Vector(vector) => Some(vector.items.clone()),
        _ => None,
    }
}

fn own(vm: &Vm, this: &Value) -> Vec<Value> {
    items(vm, this).unwrap_or_default()
}

fn vector_kind(vm: &Vm, value: &Value) -> Option<Kind> {
    match &vm.get(value.object()?).native {
        Native::Vector(vector) => Some(vector.kind),
        _ => None,
    }
}

fn store(vm: &mut Vm, this: &Value, values: Vec<Value>) {
    if let Value::Object(o) = this {
        match &mut vm.get_mut(*o).native {
            Native::Array(items) => *items = values.into_iter().map(Some).collect(),
            Native::Vector(vector) => vector.items = values,
            _ => {}
        }
    }
}

/// Makes a new list of the same type as `like`.
fn similar(vm: &mut Vm, like: &Value, values: Vec<Value>) -> Value {
    match vector_kind(vm, like) {
        Some(kind) => vm.new_vector(kind, values),
        None => vm.new_array(values),
    }
}

fn check_resize(vm: &mut Vm, this: &Value) -> Res<()> {
    if let Value::Object(o) = this
        && let Native::Vector(vector) = &vm.get(*o).native
        && vector.fixed
    {
        return Err(vm.error("RangeError", 1126, "Cannot change the length of a fixed Vector."));
    }
    Ok(())
}

fn coerce_all(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Vec<Value>> {
    let Some(kind) = vector_kind(vm, this) else { return Ok(args.to_vec()) };
    args.iter().map(|v| vm.coerce_kind(v.clone(), kind)).collect()
}

fn array_init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    if let [value] = args
        && value.is_number()
    {
        let length = vm.to_number(value)?;
        if length < 0.0 || length.fract() != 0.0 || length > u32::MAX as f64 {
            let shown = crate::value::number_to_string(length);
            let message = format!("Array index is not a positive integer ({shown}).");
            return Err(vm.error("RangeError", 1005, &message));
        }
        return set_length(vm, this, args);
    }
    store(vm, this, args.to_vec());
    Ok(Value::Undefined)
}

fn vector_init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let kind = vm.class_of(this).and_then(|c| vm.class(c).element).unwrap_or(Kind::Any);
    if let Value::Object(o) = this
        && let Native::Vector(vector) = &mut vm.get_mut(*o).native
    {
        vector.kind = kind;
    }
    let length = int_arg(vm, args, 0, 0)? as u32;
    set_length(vm, this, &[Value::Uint(length)])?;
    set_fixed(vm, this, &[Value::Bool(arg(args, 1).to_bool())])
}

/// `Vector.<T>(list)`
pub fn vector_from(vm: &mut Vm, kind: Kind, args: &[Value]) -> Res<Value> {
    let source = arg(args, 0);
    if vector_kind(vm, &source) == Some(kind) {
        return Ok(source);
    }
    let Some(values) = items(vm, &source) else {
        let class = vm.vector_class(kind);
        return vm.coerce_kind(source, Kind::Class(class));
    };
    let values: Res<Vec<_>> = values.into_iter().map(|v| vm.coerce_kind(v, kind)).collect();
    let values = values?;
    Ok(vm.new_vector(kind, values))
}

fn length(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::Array(items)) => items.len().into(),
        Some(Native::Vector(vector)) => vector.items.len().into(),
        _ => Value::Uint(0),
    })
}

fn set_length(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let length = vm.to_i32(&arg(args, 0))? as u32 as usize;
    if length > MAX_LENGTH {
        return Err(vm.error("Error", 1000, "The system is out of memory."));
    }
    check_resize(vm, this)?;
    if let Value::Object(o) = this {
        match &mut vm.get_mut(*o).native {
            Native::Array(items) => items.resize(length, None),
            Native::Vector(vector) => {
                let empty = match vector.kind {
                    Kind::Int => Value::Int(0),
                    Kind::Uint => Value::Uint(0),
                    Kind::Number => Value::Number(0.0),
                    Kind::Bool => Value::Bool(false),
                    Kind::Any => Value::Undefined,
                    _ => Value::Null,
                };
                vector.items.resize(length, empty);
            }
            _ => {}
        }
    }
    Ok(Value::Undefined)
}

fn fixed(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    Ok(match this.object().map(|o| &vm.get(o).native) {
        Some(Native::Vector(vector)) => vector.fixed.into(),
        _ => false.into(),
    })
}

fn set_fixed(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    if let Value::Object(o) = this
        && let Native::Vector(vector) = &mut vm.get_mut(*o).native
    {
        vector.fixed = arg(args, 0).to_bool();
    }
    Ok(Value::Undefined)
}

fn concat(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut out = own(vm, this);
    let kind = vector_kind(vm, this);
    for value in args {
        match (items(vm, value), kind) {
            (Some(items), None) if vector_kind(vm, value).is_none() => out.extend(items),
            (Some(items), Some(kind)) => {
                for item in items {
                    out.push(vm.coerce_kind(item, kind)?);
                }
            }
            (None, Some(_)) => {
                let class = vm.class_of(this).unwrap_or(vm.core.vector);
                vm.coerce_kind(value.clone(), Kind::Class(class))?;
            }
            _ => out.push(value.clone()),
        }
    }
    Ok(similar(vm, this, out))
}

fn join(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let separator = match args.first() {
        Some(value) if !matches!(value, Value::Undefined) => vm.to_str(value)?,
        _ => Str::new(","),
    };
    let is_array = vector_kind(vm, this).is_none();
    let mut out = String::new();
    if vm.depth > 200 {
        return Err(vm.error("StackOverflowError", 1023, "Stack overflow occurred."));
    }
    vm.depth += 1;
    for (index, value) in own(vm, this).iter().enumerate() {
        if index > 0 {
            out.push_str(&separator);
        }
        if !(is_array && value.is_nothing()) {
            out.push_str(&vm.to_str(value)?);
        }
        if out.len() > crate::interp::MAX_TEXT {
            return Err(vm.error("Error", 1000, "The system is out of memory."));
        }
    }
    vm.depth -= 1;
    Ok(out.into())
}

fn push(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    check_resize(vm, this)?;
    let values = coerce_all(vm, this, args)?;
    if let Value::Object(o) = this {
        match &mut vm.get_mut(*o).native {
            Native::Array(items) => items.extend(values.into_iter().map(Some)),
            Native::Vector(vector) => vector.items.extend(values),
            _ => {}
        }
    }
    length(vm, this, &[])
}

fn pop(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    check_resize(vm, this)?;
    let kind = vector_kind(vm, this);
    let value = match this.object().map(|o| &mut vm.get_mut(o).native) {
        Some(Native::Array(items)) => items.pop().flatten(),
        Some(Native::Vector(vector)) => vector.items.pop(),
        _ => None,
    };
    empty_or(vm, value, kind)
}

fn shift(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    check_resize(vm, this)?;
    let kind = vector_kind(vm, this);
    let value = match this.object().map(|o| &mut vm.get_mut(o).native) {
        Some(Native::Array(items)) if !items.is_empty() => items.remove(0),
        Some(Native::Vector(vector)) if !vector.items.is_empty() => Some(vector.items.remove(0)),
        _ => None,
    };
    empty_or(vm, value, kind)
}

/// Taking from an empty Vector gives its type's default value.
fn empty_or(vm: &mut Vm, value: Option<Value>, kind: Option<Kind>) -> Res<Value> {
    match (value, kind) {
        (Some(value), _) => Ok(value),
        (None, None) => Ok(Value::Undefined),
        (None, Some(Kind::Number)) => Ok(Value::Number(0.0)),
        (None, Some(kind)) => vm.coerce_kind(Value::Undefined, kind),
    }
}

fn unshift(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    check_resize(vm, this)?;
    let values = coerce_all(vm, this, args)?;
    match this.object().map(|o| &mut vm.get_mut(o).native) {
        Some(Native::Array(items)) => drop(items.splice(0..0, values.into_iter().map(Some))),
        Some(Native::Vector(vector)) => drop(vector.items.splice(0..0, values)),
        _ => {}
    }
    length(vm, this, &[])
}

fn insert_at(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    check_resize(vm, this)?;
    let mut values = own(vm, this);
    let at = relative(number_arg(vm, args, 0, 0.0)?, values.len());
    let new = coerce_all(vm, this, &[arg(args, 1)])?;
    values.splice(at..at, new);
    store(vm, this, values);
    Ok(Value::Undefined)
}

fn remove_at(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    check_resize(vm, this)?;
    let mut values = own(vm, this);
    let index = int_arg(vm, args, 0, 0)?;
    let mut at = if index < 0 { index as i64 + values.len() as i64 } else { index as i64 };
    if at < 0 && vector_kind(vm, this).is_none() {
        at = 0;
    }
    if at < 0 || at >= values.len() as i64 {
        if vector_kind(vm, this).is_some() {
            return Err(vm.range_error(index as f64, values.len()));
        }
        return Ok(Value::Undefined);
    }
    let value = values.remove(at as usize);
    store(vm, this, values);
    Ok(value)
}

fn reverse(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    match this.object().map(|o| &mut vm.get_mut(o).native) {
        Some(Native::Array(items)) => items.reverse(),
        Some(Native::Vector(vector)) => vector.items.reverse(),
        _ => {}
    }
    Ok(this.clone())
}

fn slice(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let values = own(vm, this);
    let from = relative(number_arg(vm, args, 0, 0.0)?, values.len());
    let to = relative(number_arg(vm, args, 1, f64::INFINITY)?, values.len());
    let part = values.get(from..to).unwrap_or_default().to_vec();
    Ok(similar(vm, this, part))
}

fn splice(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    if args.is_empty() {
        return Ok(Value::Undefined);
    }
    let mut values = own(vm, this);
    let from = relative(number_arg(vm, args, 0, 0.0)?, values.len());
    let count = number_arg(vm, args, 1, f64::INFINITY)?.max(0.0);
    let to = relative(from as f64 + count, values.len());
    let new = coerce_all(vm, this, args.get(2..).unwrap_or_default())?;
    if new.len() != to - from {
        check_resize(vm, this)?;
    }
    let removed = values.splice(from..to, new).collect();
    store(vm, this, values);
    Ok(similar(vm, this, removed))
}

fn index_of(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let values = own(vm, this);
    let from = relative(number_arg(vm, args, 1, 0.0)?, values.len());
    let find = arg(args, 0);
    let found = (from..values.len()).find(|i| vm.strict_equals(&values[*i], &find));
    Ok(found.map_or(-1, |i| i as i32).into())
}

fn last_index_of(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let values = own(vm, this);
    let from = number_arg(vm, args, 1, f64::INFINITY)?;
    let from = if from < 0.0 { (from + values.len() as f64).max(0.0) } else { from };
    if values.is_empty() {
        return Ok((-1).into());
    }
    let from = (from as usize).min(values.len() - 1);
    let find = arg(args, 0);
    let found = (0..=from).rev().find(|i| vm.strict_equals(&values[*i], &find));
    Ok(found.map_or(-1, |i| i as i32).into())
}

/// Calls `callback(item, index, list)` for each item until `f` says to stop.
fn visit(
    vm: &mut Vm,
    this: &Value,
    args: &[Value],
    mut f: impl FnMut(&Value, Value) -> bool,
) -> Res<()> {
    let callback = arg(args, 0);
    if callback.is_nothing() {
        return Ok(());
    }
    let receiver = arg(args, 1);
    let count = own(vm, this).len();
    for index in 0..count {
        // Read each time, because the callback may change the list.
        let item = match this.object().map(|o| &vm.get(o).native) {
            Some(Native::Array(items)) => items.get(index).cloned().flatten().unwrap_or_default(),
            Some(Native::Vector(vector)) => match vector.items.get(index) {
                Some(value) => value.clone(),
                None => break,
            },
            _ => break,
        };
        let values = [item.clone(), Value::Int(index as i32), this.clone()];
        let result = vm.call_value(&callback, &receiver, &values)?;
        if !f(&item, result) {
            break;
        }
    }
    Ok(())
}

fn is_true(value: &Value) -> bool {
    matches!(value, Value::Bool(true))
}

fn every(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut all = true;
    visit(vm, this, args, |_, result| {
        all = is_true(&result);
        all
    })?;
    Ok(all.into())
}

fn some(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut any = false;
    visit(vm, this, args, |_, result| {
        any = is_true(&result);
        !any
    })?;
    Ok(any.into())
}

fn filter(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut out = Vec::new();
    visit(vm, this, args, |item, result| {
        if is_true(&result) {
            out.push(item.clone());
        }
        true
    })?;
    Ok(similar(vm, this, out))
}

fn for_each(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    visit(vm, this, args, |_, _| true)?;
    Ok(Value::Undefined)
}

fn map(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut out = Vec::new();
    visit(vm, this, args, |_, result| {
        out.push(result);
        true
    })?;
    let out = coerce_all(vm, this, &out)?;
    Ok(similar(vm, this, out))
}

// ----- Sorting -----

/// Merge sort that survives comparison functions that throw or contradict
/// themselves.
fn merge_sort(
    vm: &mut Vm,
    mut order: Vec<usize>,
    compare: &mut dyn FnMut(&mut Vm, usize, usize) -> Res<Ordering>,
) -> Res<Vec<usize>> {
    if order.len() < 2 {
        return Ok(order);
    }
    let right = order.split_off(order.len() / 2);
    let left = merge_sort(vm, order, compare)?;
    let right = merge_sort(vm, right, compare)?;
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut l, mut r) = (left.into_iter().peekable(), right.into_iter().peekable());
    while let (Some(&a), Some(&b)) = (l.peek(), r.peek()) {
        if compare(vm, a, b)? == Ordering::Greater {
            out.push(b);
            r.next();
        } else {
            out.push(a);
            l.next();
        }
    }
    out.extend(l);
    out.extend(r);
    Ok(out)
}

fn compare_by_flags(vm: &mut Vm, a: &Value, b: &Value, flags: u32) -> Res<Ordering> {
    // Undefined always goes last, whatever the direction.
    match (matches!(a, Value::Undefined), matches!(b, Value::Undefined)) {
        (true, true) => return Ok(Ordering::Equal),
        (true, false) => return Ok(Ordering::Greater),
        (false, true) => return Ok(Ordering::Less),
        _ => {}
    }
    let order = if flags & 16 != 0 {
        let (a, b) = (vm.to_number(a)?, vm.to_number(b)?);
        a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
    } else {
        let (a, b) = (vm.to_str(a)?, vm.to_str(b)?);
        if flags & 1 != 0 {
            a.to_lowercase().encode_utf16().cmp(b.to_lowercase().encode_utf16())
        } else {
            a.encode_utf16().cmp(b.encode_utf16())
        }
    };
    Ok(if flags & 2 != 0 { order.reverse() } else { order })
}

fn finish(vm: &mut Vm, this: &Value, values: &[Value], sorted: Option<Vec<usize>>, flags: u32) -> Value {
    let Some(sorted) = sorted else { return Value::Int(0) };
    if flags & 8 != 0 {
        return vm.new_array(sorted.into_iter().map(|i| Value::Int(i as i32)).collect());
    }
    store(vm, this, sorted.into_iter().map(|i| values[i].clone()).collect());
    this.clone()
}

/// With UNIQUESORT, equal neighbours mean the sort is refused.
fn has_equal(
    vm: &mut Vm,
    sorted: &[usize],
    compare: &mut dyn FnMut(&mut Vm, usize, usize) -> Res<Ordering>,
) -> Res<bool> {
    for pair in sorted.windows(2) {
        if compare(vm, pair[0], pair[1])? == Ordering::Equal {
            return Ok(true);
        }
    }
    Ok(false)
}

fn sort(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let values = own(vm, this);
    let first = arg(args, 0);
    let callable = vm.is_callable(&first);
    let flags = if callable { arg(args, 1) } else { first.clone() };
    let mut flags = if flags.is_nothing() { 0 } else { vm.to_i32(&flags)? as u32 };
    if vector_kind(vm, this).is_some() {
        flags &= !8;
    }
    let mut compare = |vm: &mut Vm, a: usize, b: usize| -> Res<Ordering> {
        if !callable {
            return compare_by_flags(vm, &values[a], &values[b], flags);
        }
        let pair = [values[a].clone(), values[b].clone()];
        let result = vm.call_value(&first, &Value::Null, &pair)?;
        let result = vm.to_number(&result)?;
        let order = result.partial_cmp(&0.0).unwrap_or(Ordering::Equal);
        Ok(if flags & 2 != 0 { order.reverse() } else { order })
    };
    let sorted = merge_sort(vm, (0..values.len()).collect(), &mut compare)?;
    let refused = flags & 4 != 0 && has_equal(vm, &sorted, &mut compare)?;
    Ok(finish(vm, this, &values, (!refused).then_some(sorted), flags))
}

fn sort_on(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let values = own(vm, this);
    let names = arg(args, 0);
    let names = items(vm, &names).unwrap_or_else(|| vec![names]);
    let options = arg(args, 1);
    let options = match items(vm, &options) {
        Some(list) if list.len() == names.len() => list,
        Some(_) => vec![Value::Int(0); names.len()],
        None => vec![options; names.len()],
    };
    let mut fields = Vec::new();
    for (name, option) in names.iter().zip(&options) {
        let name = PropName::new(std::rc::Rc::new([crate::vm::PUBLIC]), Key::from_text(&vm.to_str(name)?));
        let flags = if option.is_nothing() { 0 } else { vm.to_i32(option)? as u32 };
        let mut column = Vec::new();
        for value in &values {
            let known = !value.is_nothing() && vm.has_property(value, &name)?;
            column.push(if known { vm.get_property(value, &name)? } else { Value::Undefined });
        }
        fields.push((column, flags));
    }
    let mut compare = |vm: &mut Vm, a: usize, b: usize| -> Res<Ordering> {
        for (column, flags) in &fields {
            let order = compare_by_flags(vm, &column[a], &column[b], *flags)?;
            if order != Ordering::Equal {
                return Ok(order);
            }
        }
        Ok(Ordering::Equal)
    };
    let flags = fields.first().map_or(0, |(_, flags)| *flags);
    let sorted = merge_sort(vm, (0..values.len()).collect(), &mut compare)?;
    let refused = flags & 4 != 0 && has_equal(vm, &sorted, &mut compare)?;
    Ok(finish(vm, this, &values, (!refused).then_some(sorted), flags))
}
