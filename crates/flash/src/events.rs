//! flash.events, and how events travel through the display list.

use std::rc::Rc;

use rp_avm2::builtins::{arg, int_arg, text_arg};
use rp_avm2::vm::Listener;
use rp_avm2::{Kind, PropName, Res, Str, Value, Vm};

use crate::stage::{Id, host, node_of};

/// Hidden slot: 0 while travelling, 1 after stopPropagation, 2 after
/// stopImmediatePropagation.
const STOPPED: &str = "\0stopped";
const PREVENTED: &str = "\0prevented";

/// Events the player sends to every listener, on stage or not.
const BROADCAST: [&str; 6] =
    ["enterFrame", "exitFrame", "frameConstructed", "render", "activate", "deactivate"];

struct EventClass {
    name: &'static str,
    base: &'static str,
    /// Constructor arguments after type, bubbles and cancelable.
    fields: &'static [(&'static str, Start)],
    constants: &'static [(&'static str, &'static str)],
}

#[derive(Clone, Copy)]
enum Start {
    Null,
    Text,
    Number(f64),
    Int(i32),
    Bool(bool),
}

use Start::{Bool, Int, Null, Number, Text};

const MOUSE: &[(&str, Start)] = &[
    ("localX", Number(f64::NAN)),
    ("localY", Number(f64::NAN)),
    ("relatedObject", Null),
    ("ctrlKey", Bool(false)),
    ("altKey", Bool(false)),
    ("shiftKey", Bool(false)),
    ("buttonDown", Bool(false)),
    ("delta", Int(0)),
    ("stageX", Number(f64::NAN)),
    ("stageY", Number(f64::NAN)),
];

const CLASSES: &[EventClass] = &[
    EventClass {
        name: "Event",
        base: "Object",
        fields: &[],
        constants: &[
            ("ACTIVATE", "activate"),
            ("ADDED", "added"),
            ("ADDED_TO_STAGE", "addedToStage"),
            ("CANCEL", "cancel"),
            ("CHANGE", "change"),
            ("CLEAR", "clear"),
            ("CLOSE", "close"),
            ("COMPLETE", "complete"),
            ("CONNECT", "connect"),
            ("COPY", "copy"),
            ("CUT", "cut"),
            ("DEACTIVATE", "deactivate"),
            ("ENTER_FRAME", "enterFrame"),
            ("EXIT_FRAME", "exitFrame"),
            ("FRAME_CONSTRUCTED", "frameConstructed"),
            ("FRAME_LABEL", "frameLabel"),
            ("FULLSCREEN", "fullScreen"),
            ("ID3", "id3"),
            ("INIT", "init"),
            ("MOUSE_LEAVE", "mouseLeave"),
            ("OPEN", "open"),
            ("PASTE", "paste"),
            ("REMOVED", "removed"),
            ("REMOVED_FROM_STAGE", "removedFromStage"),
            ("RENDER", "render"),
            ("RESIZE", "resize"),
            ("SCROLL", "scroll"),
            ("SELECT", "select"),
            ("SELECT_ALL", "selectAll"),
            ("SOUND_COMPLETE", "soundComplete"),
            ("TAB_CHILDREN_CHANGE", "tabChildrenChange"),
            ("TAB_ENABLED_CHANGE", "tabEnabledChange"),
            ("TAB_INDEX_CHANGE", "tabIndexChange"),
            ("UNLOAD", "unload"),
        ],
    },
    EventClass {
        name: "MouseEvent",
        base: "Event",
        fields: MOUSE,
        constants: &[
            ("CLICK", "click"),
            ("DOUBLE_CLICK", "doubleClick"),
            ("MOUSE_DOWN", "mouseDown"),
            ("MOUSE_MOVE", "mouseMove"),
            ("MOUSE_OUT", "mouseOut"),
            ("MOUSE_OVER", "mouseOver"),
            ("MOUSE_UP", "mouseUp"),
            ("MOUSE_WHEEL", "mouseWheel"),
            ("RELEASE_OUTSIDE", "releaseOutside"),
            ("RIGHT_CLICK", "rightClick"),
            ("ROLL_OUT", "rollOut"),
            ("ROLL_OVER", "rollOver"),
        ],
    },
    EventClass {
        name: "KeyboardEvent",
        base: "Event",
        fields: &[
            ("charCode", Int(0)),
            ("keyCode", Int(0)),
            ("keyLocation", Int(0)),
            ("ctrlKey", Bool(false)),
            ("altKey", Bool(false)),
            ("shiftKey", Bool(false)),
        ],
        constants: &[("KEY_DOWN", "keyDown"), ("KEY_UP", "keyUp")],
    },
    EventClass {
        name: "FocusEvent",
        base: "Event",
        fields: &[("relatedObject", Null), ("shiftKey", Bool(false)), ("keyCode", Int(0))],
        constants: &[
            ("FOCUS_IN", "focusIn"),
            ("FOCUS_OUT", "focusOut"),
            ("KEY_FOCUS_CHANGE", "keyFocusChange"),
            ("MOUSE_FOCUS_CHANGE", "mouseFocusChange"),
        ],
    },
    EventClass {
        name: "TimerEvent",
        base: "Event",
        fields: &[],
        constants: &[("TIMER", "timer"), ("TIMER_COMPLETE", "timerComplete")],
    },
    EventClass {
        name: "ProgressEvent",
        base: "Event",
        fields: &[("bytesLoaded", Number(0.0)), ("bytesTotal", Number(0.0))],
        constants: &[("PROGRESS", "progress"), ("SOCKET_DATA", "socketData")],
    },
    EventClass {
        name: "TextEvent",
        base: "Event",
        fields: &[("text", Text)],
        constants: &[("LINK", "link"), ("TEXT_INPUT", "textInput")],
    },
    EventClass {
        name: "ErrorEvent",
        base: "TextEvent",
        fields: &[("text", Text), ("errorID", Int(0))],
        constants: &[("ERROR", "error")],
    },
    EventClass {
        name: "IOErrorEvent",
        base: "ErrorEvent",
        fields: &[("text", Text), ("errorID", Int(0))],
        constants: &[("IO_ERROR", "ioError")],
    },
    EventClass {
        name: "SecurityErrorEvent",
        base: "ErrorEvent",
        fields: &[("text", Text), ("errorID", Int(0))],
        constants: &[("SECURITY_ERROR", "securityError")],
    },
    EventClass {
        name: "AsyncErrorEvent",
        base: "ErrorEvent",
        fields: &[("text", Text), ("error", Null)],
        constants: &[("ASYNC_ERROR", "asyncError")],
    },
    EventClass {
        name: "HTTPStatusEvent",
        base: "Event",
        fields: &[("status", Int(0))],
        constants: &[("HTTP_STATUS", "httpStatus")],
    },
    EventClass {
        name: "NetStatusEvent",
        base: "Event",
        fields: &[("info", Null)],
        constants: &[("NET_STATUS", "netStatus")],
    },
    EventClass {
        name: "StatusEvent",
        base: "Event",
        fields: &[("code", Text), ("level", Text)],
        constants: &[("STATUS", "status")],
    },
    EventClass {
        name: "ContextMenuEvent",
        base: "Event",
        fields: &[("mouseTarget", Null), ("contextMenuOwner", Null)],
        constants: &[("MENU_ITEM_SELECT", "menuItemSelect"), ("MENU_SELECT", "menuSelect")],
    },
    EventClass {
        name: "FullScreenEvent",
        base: "Event",
        fields: &[("fullScreen", Bool(false)), ("interactive", Bool(false))],
        constants: &[("FULL_SCREEN", "fullScreen")],
    },
];

pub fn register(vm: &mut Vm) {
    vm.define("flash.events", "IEventDispatcher", "Object").interface().build();
    vm.define("flash.events", "EventDispatcher", "Object")
        .init(|vm, this, args| {
            // An object can dispatch events in the name of another one.
            if let (Value::Object(o), Some(target)) = (this, args.first())
                && !target.is_nothing()
            {
                let key = rp_avm2::builtins::key("\0target");
                vm.get_mut(*o).table_mut().set_hidden(key, target.clone());
            }
            Ok(Value::Undefined)
        })
        .method("addEventListener", add_listener)
        .method("removeEventListener", remove_listener)
        .method("dispatchEvent", |vm, this, args| {
            let event = arg(args, 0);
            if event.is_nothing() {
                return Err(vm.type_error(2007, "Parameter event must be non-null."));
            }
            Ok(dispatch(vm, this, &event)?.into())
        })
        .method("hasEventListener", |vm, this, args| {
            let kind = text_arg(vm, args, 0)?;
            Ok(listens(vm, this, &kind).into())
        })
        .method("willTrigger", |vm, this, args| {
            let kind = text_arg(vm, args, 0)?;
            let path = path(vm, this, this);
            Ok(path.iter().any(|v| listens(vm, v, &kind)).into())
        })
        .method("toString", rp_avm2::builtins::object_to_string)
        .build();
    let dispatcher = vm.native_class("EventDispatcher");
    let interface = vm.native_class("IEventDispatcher");
    vm.classes[dispatcher.0 as usize].interfaces.push(interface);

    for class in CLASSES {
        let base = class.base;
        let known: Vec<&str> =
            CLASSES.iter().filter(|c| c.name == base).flat_map(|c| c.fields).map(|f| f.0).collect();
        let mut builder =
            vm.define("flash.events", class.name, base).init(event_init).constants(class.constants);
        if class.name == "Event" {
            builder = builder
                .slot("type", Value::Null, Kind::Str)
                .slot("bubbles", Value::Bool(false), Kind::Bool)
                .slot("cancelable", Value::Bool(false), Kind::Bool)
                .slot("eventPhase", Value::Uint(2), Kind::Uint)
                .slot("target", Value::Null, Kind::Any)
                .slot("currentTarget", Value::Null, Kind::Any)
                .slot(STOPPED, Value::Int(0), Kind::Int)
                .slot(PREVENTED, Value::Bool(false), Kind::Bool)
                .method("clone", clone)
                .method("toString", event_to_string)
                .method("formatToString", format_to_string)
                .method("stopPropagation", |vm, this, _| {
                    let old = get(vm, this, STOPPED)?;
                    let old = vm.to_i32(&old)?;
                    set(vm, this, STOPPED, Value::Int(old.max(1)))
                })
                .method("stopImmediatePropagation", |vm, this, _| {
                    set(vm, this, STOPPED, Value::Int(2))
                })
                .method("preventDefault", |vm, this, _| {
                    if get(vm, this, "cancelable")?.to_bool() {
                        set(vm, this, PREVENTED, Value::Bool(true))?;
                    }
                    Ok(Value::Undefined)
                })
                .method("isDefaultPrevented", |vm, this, _| get(vm, this, PREVENTED));
        }
        if class.name == "MouseEvent" {
            builder = builder.method("updateAfterEvent", rp_avm2::builtins::nothing);
        }
        if class.name == "TimerEvent" || class.name == "KeyboardEvent" {
            builder = builder.method("updateAfterEvent", rp_avm2::builtins::nothing);
        }
        for (name, default) in class.fields.iter().filter(|(n, _)| !known.contains(n)) {
            let (value, kind) = match default {
                Null => (Value::Null, Kind::Any),
                Text => (Value::str(""), Kind::Str),
                Number(n) => (Value::Number(*n), Kind::Number),
                Int(i) => (Value::Int(*i), Kind::Int),
                Bool(b) => (Value::Bool(*b), Kind::Bool),
            };
            builder = builder.slot(name, value, kind);
        }
        builder.build();
    }
    vm.define("flash.events", "EventPhase", "Object")
        .constant("CAPTURING_PHASE", 1u32)
        .constant("AT_TARGET", 2u32)
        .constant("BUBBLING_PHASE", 3u32)
        .build();
}

pub fn get(vm: &mut Vm, object: &Value, name: &str) -> Res<Value> {
    vm.get_property(object, &PropName::public(name))
}

pub fn set(vm: &mut Vm, object: &Value, name: &str, value: Value) -> Res<Value> {
    vm.set_property(object, &PropName::public(name), value)?;
    Ok(Value::Undefined)
}

/// The built in class that an event belongs to or extends.
fn event_class(vm: &Vm, this: &Value) -> &'static EventClass {
    let mut class = vm.class_of(this);
    while let Some(id) = class {
        let info = vm.class(id);
        if &*info.package == "flash.events"
            && let Some(found) = CLASSES.iter().find(|c| *c.name == *info.name)
        {
            return found;
        }
        class = info.base;
    }
    &CLASSES[0]
}

fn event_init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let kind = text_arg(vm, args, 0)?;
    set(vm, this, "type", Value::Str(kind))?;
    set(vm, this, "bubbles", Value::Bool(arg(args, 1).to_bool()))?;
    set(vm, this, "cancelable", Value::Bool(arg(args, 2).to_bool()))?;
    let fields = event_class(vm, this).fields;
    for ((name, _), value) in fields.iter().zip(args.iter().skip(3)) {
        set(vm, this, name, value.clone())?;
    }
    Ok(Value::Undefined)
}

fn clone(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let Value::Object(o) = this else { return Ok(Value::Null) };
    // The copy is an event of the built in class, not of the script's subclass.
    let class = vm.native_class(event_class(vm, this).name);
    let copy = vm.alloc(class);
    let count = vm.get(copy).slots.len();
    let values = vm.get(*o).slots[..count].to_vec();
    vm.get_mut(copy).slots = values;
    let copy = Value::Object(copy);
    set(vm, &copy, STOPPED, Value::Int(0))?;
    set(vm, &copy, "target", Value::Null)?;
    set(vm, &copy, "currentTarget", Value::Null)?;
    set(vm, &copy, "eventPhase", Value::Uint(2))?;
    Ok(copy)
}

fn describe(vm: &mut Vm, this: &Value, class: &str, names: &[Str]) -> Res<Value> {
    let mut out = format!("[{class}");
    for name in names {
        let value = get(vm, this, name)?;
        let text = vm.to_str(&value)?;
        if matches!(value, Value::Str(_)) {
            out.push_str(&format!(" {name}=\"{text}\""));
        } else {
            out.push_str(&format!(" {name}={text}"));
        }
    }
    Ok(Value::from(out + "]"))
}

fn event_to_string(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let class = event_class(vm, this);
    let mut names: Vec<Str> =
        ["type", "bubbles", "cancelable", "eventPhase"].iter().map(|n| Str::new(n)).collect();
    names.extend(class.fields.iter().map(|(n, _)| Str::new(n)));
    if class.base == "ErrorEvent" || class.name == "ErrorEvent" {
        names.pop();
    }
    describe(vm, this, class.name, &names)
}

fn format_to_string(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let class = text_arg(vm, args, 0)?;
    let names: Res<Vec<Str>> = args.iter().skip(1).map(|v| vm.to_str(v)).collect();
    describe(vm, this, &class, &names?)
}

fn add_listener(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let kind = text_arg(vm, args, 0)?;
    let function = arg(args, 1);
    if !vm.is_callable(&function) {
        return Err(vm.type_error(2007, "Parameter listener must be non-null."));
    }
    let capture = arg(args, 2).to_bool();
    let priority = int_arg(vm, args, 3, 0)?;
    let Value::Object(o) = this else { return Ok(Value::Undefined) };
    if find(vm, this, &kind, &function, capture).is_some() {
        return Ok(Value::Undefined);
    }
    if BROADCAST.contains(&&*kind) {
        let list = host(vm).broadcast.entry(kind.clone()).or_default();
        if !list.contains(o) {
            list.push(*o);
        }
    }
    host(vm).listened.insert(kind.clone());
    let list = &mut vm.get_mut(*o).listeners;
    let at = list.iter().position(|l| l.kind == kind && l.priority < priority).unwrap_or(list.len());
    list.insert(at, Listener { kind, function, capture, priority });
    Ok(Value::Undefined)
}

/// Methods get a new function object each time they are read, so compare what
/// they call instead.
fn same_function(vm: &Vm, a: &Value, b: &Value) -> bool {
    use rp_avm2::Native::Function;
    let (Value::Object(a), Value::Object(b)) = (a, b) else { return false };
    if a == b {
        return true;
    }
    match (&vm.get(*a).native, &vm.get(*b).native) {
        (Function(f, Some(x)), Function(g, Some(y))) => Rc::ptr_eq(f, g) && vm.strict_equals(x, y),
        _ => false,
    }
}

fn find(vm: &Vm, this: &Value, kind: &str, function: &Value, capture: bool) -> Option<usize> {
    let listeners = &vm.get(this.object()?).listeners;
    listeners.iter().position(|l| {
        &*l.kind == kind && l.capture == capture && same_function(vm, &l.function, function)
    })
}

fn remove_listener(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let kind = text_arg(vm, args, 0)?;
    let capture = arg(args, 2).to_bool();
    if let Some(at) = find(vm, this, &kind, &arg(args, 1), capture)
        && let Value::Object(o) = this
    {
        vm.get_mut(*o).listeners.remove(at);
        if !listens(vm, this, &kind)
            && let Some(list) = host(vm).broadcast.get_mut(&kind)
        {
            list.retain(|other| other != o);
        }
    }
    Ok(Value::Undefined)
}

fn listens(vm: &Vm, value: &Value, kind: &str) -> bool {
    value.object().is_some_and(|o| vm.get(o).listeners.iter().any(|l| &*l.kind == kind))
}

/// The target followed by its parents.
/// The target and everything that contains it. `shown` is what the event says
/// its target is, which differs for a dispatcher that works for another object.
fn path(vm: &mut Vm, target: &Value, shown: &Value) -> Vec<Value> {
    let mut path = vec![target.clone()];
    let mut current: Option<Id> = node_of(vm, shown);
    while let Some(id) = current {
        current = host(vm).node(id).parent;
        if let Some(parent) = current {
            path.extend(host(vm).node(parent).object.map(Value::Object));
        }
    }
    path
}

/// Sends an event. Returns false if a listener called preventDefault.
pub fn dispatch(vm: &mut Vm, target: &Value, event: &Value) -> Res<bool> {
    let mut event = event.clone();
    let kind = get(vm, &event, "type")?;
    let kind = vm.to_str(&kind)?;
    let bubbles = get(vm, &event, "bubbles")?.to_bool();
    let shown = target
        .object()
        .and_then(|o| vm.get(o).table.as_ref()?.get(&rp_avm2::builtins::key("\0target")).cloned())
        .unwrap_or_else(|| target.clone());
    let path = path(vm, target, &shown);
    // An event that nobody listens for stays as it was.
    let heard = path.iter().enumerate().any(|(index, object)| {
        let listeners = object.object().map(|o| vm.get(o).listeners.iter());
        listeners.into_iter().flatten().any(|l| {
            *l.kind == *kind && if index == 0 { !l.capture } else { l.capture || bubbles }
        })
    });
    if !heard {
        return Ok(!get(vm, &event, PREVENTED)?.to_bool());
    }
    if !get(vm, &event, "target")?.is_nothing() {
        event = vm.call_property(&event, &PropName::public("clone"), &[])?;
    }
    set(vm, &event, "target", shown)?;
    for object in path.iter().skip(1).rev() {
        if !deliver(vm, object, &event, &kind, 1)? {
            break;
        }
    }
    let going = get(vm, &event, STOPPED)?;
    if vm.to_i32(&going)? == 0
        && deliver(vm, target, &event, &kind, 2)?
        && bubbles
    {
        for object in path.iter().skip(1) {
            if !deliver(vm, object, &event, &kind, 3)? {
                break;
            }
        }
    }
    Ok(!get(vm, &event, PREVENTED)?.to_bool())
}

/// Calls the listeners of one object. Returns false if the event was stopped.
fn deliver(vm: &mut Vm, object: &Value, event: &Value, kind: &str, phase: u32) -> Res<bool> {
    let Value::Object(o) = object else { return Ok(true) };
    let wanted = |l: &&Listener| &*l.kind == kind && l.capture == (phase == 1);
    let listeners: Vec<Value> =
        vm.get(*o).listeners.iter().filter(wanted).map(|l| l.function.clone()).collect();
    if listeners.is_empty() {
        return Ok(true);
    }
    set(vm, event, "currentTarget", object.clone())?;
    set(vm, event, "eventPhase", Value::Uint(phase))?;
    for function in listeners {
        let result = vm.call_value(&function, &Value::Null, std::slice::from_ref(event));
        crate::stage::report(vm, result)?;
        let stopped = get(vm, event, STOPPED)?;
        if vm.to_i32(&stopped)? == 2 {
            return Ok(false);
        }
    }
    let stopped = get(vm, event, STOPPED)?;
    Ok(vm.to_i32(&stopped)? == 0)
}

pub fn make(vm: &mut Vm, class: &str, kind: &str, bubbles: bool, rest: &[Value]) -> Res<Value> {
    let mut args = vec![Value::str(kind), Value::Bool(bubbles), Value::Bool(false)];
    args.extend_from_slice(rest);
    vm.construct(vm.native_class(class), &args)
}

/// Creates and sends a simple event, if anything listens for it.
pub fn send(vm: &mut Vm, target: &Value, kind: &str, bubbles: bool) -> Res<()> {
    if host(vm).listened.contains(kind) {
        let event = make(vm, "Event", kind, bubbles, &[])?;
        dispatch(vm, target, &event)?;
    }
    Ok(())
}

pub fn broadcast(vm: &mut Vm, kind: &str) -> Res<()> {
    let Some(list) = host(vm).broadcast.get(kind).cloned() else { return Ok(()) };
    for object in list {
        let event = make(vm, "Event", kind, false, &[])?;
        let object = Value::Object(object);
        set(vm, &event, "target", object.clone())?;
        deliver(vm, &object, &event, kind, 2)?;
    }
    Ok(())
}
