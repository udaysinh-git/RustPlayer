//! `describeType`: lists the members of a class as XML. Classes built into the
//! player are listed without their members.

use std::fmt::Write;
use std::rc::Rc;

use super::{arg, escape_xml, xml};
use crate::abc::{Trait, TraitKind};
use crate::value::Value;
use crate::vm::{ClassId, NsKind, Res, Unit, Vm};

fn quote(text: &str) -> String {
    match escape_xml(text, true) {
        Value::Str(text) => text.to_string(),
        _ => String::new(),
    }
}

fn type_name(vm: &Vm, unit: &Unit, index: u32) -> String {
    let Some(name) = unit.names.get(index as usize).filter(|_| index != 0) else {
        return "*".into();
    };
    if let Some((base, element)) = name.generic {
        return format!("{}.<{}>", type_name(vm, unit, base), type_name(vm, unit, element));
    }
    let Some(fixed) = &name.fixed else { return "*".into() };
    let mut packages = fixed.ns.iter().map(|ns| &vm.ns_names[ns.0 as usize].1);
    match packages.find(|p| !p.is_empty()) {
        Some(package) => format!("{}::{}", &**package, &*fixed.text()),
        None => fixed.text().to_string(),
    }
}

/// Name and namespace of a member that everyone may use.
fn open_name(vm: &Vm, unit: &Unit, item: &Trait) -> Option<(String, String)> {
    let fixed = unit.names.get(item.name as usize)?.fixed.as_ref()?;
    let (kind, uri) = fixed.ns.first().map(|ns| &vm.ns_names[ns.0 as usize])?;
    let uri = if uri.is_empty() { String::new() } else { format!(" uri=\"{}\"", quote(uri)) };
    (*kind == NsKind::Public).then(|| (quote(&fixed.text()), uri))
}

fn parameters(vm: &Vm, unit: &Unit, method: u32, out: &mut String) {
    let Some(info) = unit.abc.methods.get(method as usize) else { return };
    let required = info.params.len().saturating_sub(info.optional.len());
    for (index, param) in info.params.iter().enumerate() {
        let (kind, optional) = (quote(&type_name(vm, unit, *param)), index >= required);
        let at = index + 1;
        let _ = write!(out, "<parameter index=\"{at}\" type=\"{kind}\" optional=\"{optional}\"/>");
    }
}

/// Lists members, leaving out names in `seen`.
fn members(
    vm: &Vm,
    unit: &Unit,
    traits: &[Trait],
    owner: &str,
    seen: &mut Vec<String>,
    lists: &mut [String; 3],
) {
    let method = |index: u32| unit.abc.methods.get(index as usize);
    for item in traits {
        let Some((name, uri)) = open_name(vm, unit, item) else { continue };
        if seen.contains(&name) {
            continue;
        }
        match &item.kind {
            TraitKind::Slot { type_name: kind, constant, .. } => {
                let tag = if *constant { "constant" } else { "variable" };
                let kind = quote(&type_name(vm, unit, *kind));
                let _ = write!(lists[0], "<{tag} name=\"{name}\" type=\"{kind}\"{uri}/>");
            }
            TraitKind::Getter { .. } | TraitKind::Setter { .. } => {
                let same = |other: &&Trait| other.name == item.name;
                let mut getter = None;
                let mut setter = None;
                for other in traits.iter().filter(same) {
                    match other.kind {
                        TraitKind::Getter { method: m } => getter = method(m),
                        TraitKind::Setter { method: m } => setter = method(m),
                        _ => {}
                    }
                }
                let access = match (getter, setter) {
                    (Some(_), Some(_)) => "readwrite",
                    (Some(_), None) => "readonly",
                    _ => "writeonly",
                };
                let kind = match (getter, setter) {
                    (Some(getter), _) => getter.return_type,
                    (_, Some(setter)) => setter.params.first().copied().unwrap_or(0),
                    _ => 0,
                };
                let kind = quote(&type_name(vm, unit, kind));
                let _ = write!(
                    lists[1],
                    "<accessor name=\"{name}\" access=\"{access}\" type=\"{kind}\" \
                     declaredBy=\"{owner}\"{uri}/>"
                );
            }
            TraitKind::Method { method: index } => {
                let result = method(*index).map_or(0, |m| m.return_type);
                let result = quote(&type_name(vm, unit, result));
                let _ = write!(
                    lists[2],
                    "<method name=\"{name}\" declaredBy=\"{owner}\" returnType=\"{result}\"{uri}>"
                );
                parameters(vm, unit, *index, &mut lists[2]);
                lists[2].push_str("</method>");
            }
            _ => continue,
        }
        seen.push(name);
    }
}

fn bases(vm: &Vm, class: ClassId, out: &mut String) {
    let mut next = vm.class(class).base;
    while let Some(base) = next {
        let _ = write!(out, "<extendsClass type=\"{}\"/>", quote(&vm.qualified_name(base)));
        next = vm.class(base).base;
    }
}

/// Everything an instance of the class has.
fn instance(vm: &Vm, class: ClassId, out: &mut String) {
    let mut interfaces: Vec<ClassId> = Vec::new();
    let mut seen = Vec::new();
    let mut lists = [String::new(), String::new(), String::new()];
    bases(vm, class, out);
    let mut next = Some(class);
    while let Some(id) = next {
        let info = vm.class(id);
        for interface in &info.interfaces {
            if !interfaces.contains(interface) {
                interfaces.push(*interface);
            }
        }
        if let Some((unit, index)) = &info.source
            && let Some(source) = unit.abc.instances.get(*index as usize)
        {
            let owner = quote(&vm.qualified_name(id));
            members(vm, unit, &source.traits, &owner, &mut seen, &mut lists);
        }
        next = info.base;
    }
    for interface in interfaces {
        let name = quote(&vm.qualified_name(interface));
        let _ = write!(out, "<implementsInterface type=\"{name}\"/>");
    }
    if let Some((unit, index)) = &vm.class(class).source
        && let Some(source) = unit.abc.instances.get(*index as usize)
        && !source.is_interface()
    {
        let mut list = String::new();
        parameters(vm, unit, source.init, &mut list);
        if !list.is_empty() {
            let _ = write!(out, "<constructor>{list}</constructor>");
        }
    }
    out.extend(lists);
}

pub fn describe_type(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let value = arg(args, 0);
    let mut out = String::new();
    if let Some(class) = vm.class_id(&value) {
        let name = quote(&vm.qualified_name(class));
        let _ = write!(
            out,
            "<type name=\"{name}\" base=\"Class\" isDynamic=\"true\" isFinal=\"true\" \
             isStatic=\"true\"><extendsClass type=\"Class\"/><extendsClass type=\"Object\"/>\
             "
        );
        let source: Option<(Rc<Unit>, u32)> = vm.class(class).source.clone();
        let mut lists = [String::new(), String::new(), String::new()];
        lists[1].push_str(
            "<accessor name=\"prototype\" access=\"readonly\" type=\"*\" declaredBy=\"Class\"/>",
        );
        if let Some((unit, index)) = &source
            && let Some(statics) = unit.abc.classes.get(*index as usize)
        {
            members(vm, unit, &statics.traits, &name, &mut Vec::new(), &mut lists);
        }
        out.extend(lists);
        let _ = write!(out, "<factory type=\"{name}\">");
        instance(vm, class, &mut out);
        out.push_str("</factory></type>");
    } else {
        let class = vm.class_of(&value);
        let name = match (&value, class) {
            (Value::Undefined, _) => "void".to_owned(),
            (_, Some(class)) => quote(&vm.qualified_name(class)),
            _ => "null".to_owned(),
        };
        let _ = write!(out, "<type name=\"{name}\"");
        let info = class.map(|c| vm.class(c));
        if let Some(base) = info.and_then(|c| c.base) {
            let _ = write!(out, " base=\"{}\"", quote(&vm.qualified_name(base)));
        }
        let dynamic = info.is_some_and(|c| c.instance.dynamic);
        let is_final = info.is_none_or(|c| c.is_final);
        let _ =
            write!(out, " isDynamic=\"{dynamic}\" isFinal=\"{is_final}\" isStatic=\"false\">");
        if let Some(class) = class {
            instance(vm, class, &mut out);
        }
        out.push_str("</type>");
    }
    let found = xml::parse(vm, &out)?;
    Ok(found.first().map_or(Value::Null, |id| xml::wrap(vm, *id)))
}
