//! flash.system, flash.ui and the parts of flash.net that never touch the
//! network. Nothing here gives a movie access to the computer.

use rp_avm2::builtins::{Function, arg, nothing, text_arg};
use rp_avm2::{Kind, Res, Value, Vm};

use crate::events::set;
use crate::stage::{host, player};

pub const FUNCTIONS: &[Function] = &[
    ("flash.net", "navigateToURL", open_link),
    ("flash.net", "sendToURL", nothing),
    ("flash.net", "registerClassAlias", nothing),
    ("flash.system", "fscommand", nothing),
];

/// Pages are never opened: a game should not be able to start a browser.
fn open_link(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let request = arg(args, 0);
    if request.is_nothing() {
        return Err(vm.type_error(2007, "Parameter request must be non-null."));
    }
    let url = crate::events::get(vm, &request, "url")?;
    let url = vm.to_str(&url)?;
    host(vm).errors.push(format!("blocked a link to {url}"));
    Ok(Value::Undefined)
}

const KEYS: &[(&str, i32)] = &[
    ("BACKSPACE", 8),
    ("TAB", 9),
    ("ENTER", 13),
    ("COMMAND", 15),
    ("SHIFT", 16),
    ("CONTROL", 17),
    ("ALTERNATE", 18),
    ("CAPS_LOCK", 20),
    ("NUMPAD", 21),
    ("ESCAPE", 27),
    ("SPACE", 32),
    ("PAGE_UP", 33),
    ("PAGE_DOWN", 34),
    ("END", 35),
    ("HOME", 36),
    ("LEFT", 37),
    ("UP", 38),
    ("RIGHT", 39),
    ("DOWN", 40),
    ("INSERT", 45),
    ("DELETE", 46),
    ("NUMPAD_MULTIPLY", 106),
    ("NUMPAD_ADD", 107),
    ("NUMPAD_ENTER", 108),
    ("NUMPAD_SUBTRACT", 109),
    ("NUMPAD_DECIMAL", 110),
    ("NUMPAD_DIVIDE", 111),
    ("SEMICOLON", 186),
    ("EQUAL", 187),
    ("COMMA", 188),
    ("MINUS", 189),
    ("PERIOD", 190),
    ("SLASH", 191),
    ("BACKQUOTE", 192),
    ("LEFTBRACKET", 219),
    ("BACKSLASH", 220),
    ("RIGHTBRACKET", 221),
    ("QUOTE", 222),
];

pub fn register(vm: &mut Vm) {
    register_ui(vm);
    let mut builder = vm.define("flash.system", "Capabilities", "Object");
    for name in [
        "avHardwareDisable",
        "hasAccessibility",
        "hasIME",
        "hasPrinting",
        "hasScreenBroadcast",
        "hasScreenPlayback",
        "isDebugger",
        "isEmbeddedInAcrobat",
        "supports32BitProcesses",
    ] {
        builder = builder.constant(name, false);
    }
    for name in [
        "hasAudio",
        "hasAudioEncoder",
        "hasEmbeddedVideo",
        "hasMP3",
        "hasStreamingAudio",
        "hasStreamingVideo",
        "hasTLS",
        "hasVideoEncoder",
        "localFileReadDisable",
        "supports64BitProcesses",
    ] {
        builder = builder.constant(name, true);
    }
    builder
        .constants(&[
            ("cpuArchitecture", "x86"),
            ("language", "en"),
            ("maxLevelIDC", "5.1"),
            ("manufacturer", "Adobe Windows"),
            ("os", "Windows 10"),
            ("playerType", "StandAlone"),
            ("screenColor", "color"),
            ("serverString", ""),
            ("touchscreenType", "none"),
            ("version", "WIN 32,0,0,465"),
        ])
        .constant("pixelAspectRatio", 1.0)
        .constant("screenDPI", 72.0)
        .constant("screenResolutionX", 1920.0)
        .constant("screenResolutionY", 1080.0)
        .static_method("hasMultiChannelAudio", |_, _, _| Ok(false.into()))
        .build();
    vm.define("flash.system", "System", "Object")
        .static_accessor("totalMemory", |vm, _, _| Ok(memory(vm).into()), None)
        .static_accessor("totalMemoryNumber", |vm, _, _| Ok((memory(vm) as f64).into()), None)
        .static_accessor("privateMemory", |vm, _, _| Ok((memory(vm) as f64).into()), None)
        .static_accessor("freeMemory", |_, _, _| Ok(0.0.into()), None)
        .static_accessor("vmVersion", |_, _, _| Ok(Value::str("2.1 cyclone")), None)
        .static_accessor("useCodePage", |_, _, _| Ok(false.into()), Some(nothing))
        .static_method("gc", nothing)
        .static_method("setClipboard", nothing)
        .static_method("pauseForGCIfCollectionImminent", nothing)
        .static_method("exit", nothing)
        .static_method("pause", nothing)
        .static_method("resume", nothing)
        .build();
    vm.define("flash.system", "Security", "Object")
        .constants(&[
            ("APPLICATION", "application"),
            ("LOCAL_TRUSTED", "localTrusted"),
            ("LOCAL_WITH_FILE", "localWithFile"),
            ("LOCAL_WITH_NETWORK", "localWithNetwork"),
            ("REMOTE", "remote"),
            ("sandboxType", "localTrusted"),
        ])
        .static_accessor("exactSettings", |_, _, _| Ok(true.into()), Some(nothing))
        .static_method("allowDomain", nothing)
        .static_method("allowInsecureDomain", nothing)
        .static_method("loadPolicyFile", nothing)
        .static_method("showSettings", nothing)
        .build();
    vm.define("flash.net", "URLRequest", "Object")
        .slot("url", Value::Null, Kind::Str)
        .slot("data", Value::Null, Kind::Any)
        .slot("method", Value::str("GET"), Kind::Str)
        .slot("contentType", Value::str("application/x-www-form-urlencoded"), Kind::Str)
        .slot("requestHeaders", Value::Null, Kind::Any)
        .slot("digest", Value::Null, Kind::Str)
        .init(|vm, this, args| {
            let headers = vm.new_array(Vec::new());
            set(vm, this, "requestHeaders", headers)?;
            set(vm, this, "url", arg(args, 0))
        })
        .build();
    vm.define("flash.net", "URLRequestHeader", "Object")
        .slot("name", Value::str(""), Kind::Str)
        .slot("value", Value::str(""), Kind::Str)
        .init(|vm, this, args| {
            for (name, value) in ["name", "value"].iter().zip(args) {
                set(vm, this, name, value.clone())?;
            }
            Ok(Value::Undefined)
        })
        .build();
    vm.define("flash.net", "URLRequestMethod", "Object")
        .constants(&[("GET", "GET"), ("POST", "POST"), ("PUT", "PUT"), ("DELETE", "DELETE")])
        .build();
    vm.define("flash.net", "URLLoaderDataFormat", "Object")
        .constants(&[("BINARY", "binary"), ("TEXT", "text"), ("VARIABLES", "variables")])
        .build();
    // Movies cannot talk to each other, so connecting always works and
    // sending goes nowhere.
    vm.define("flash.net", "LocalConnection", "EventDispatcher")
        .slot("client", Value::Null, Kind::Any)
        .getter("domain", |_, _, _| Ok(Value::str("localhost")))
        .method("connect", nothing)
        .method("close", nothing)
        .method("send", nothing)
        .method("allowDomain", nothing)
        .method("allowInsecureDomain", nothing)
        .build();
    let mut builder = vm
        .define("flash.display", "LoaderInfo", "EventDispatcher")
        .getter("content", |vm, _, _| {
            let player = player(vm);
            let root = player.root.and_then(|id| player.node(id).object);
            Ok(root.map_or(Value::Null, Value::Object))
        })
        .method("getLoaderInfoByDefinition", nothing);
    for name in ["parameters", "loader", "applicationDomain", "sharedEvents", "bytes"] {
        builder = builder.slot(name, Value::Null, Kind::Any);
    }
    for name in ["sameDomain", "childAllowsParent", "parentAllowsChild"] {
        builder = builder.slot(name, Value::Bool(true), Kind::Bool);
    }
    for name in ["bytesLoaded", "bytesTotal", "width", "height", "swfVersion"] {
        builder = builder.slot(name, Value::Int(0), Kind::Int);
    }
    builder
        .slot("actionScriptVersion", Value::Uint(3), Kind::Uint)
        .slot("frameRate", Value::Number(0.0), Kind::Number)
        .slot("url", Value::Null, Kind::Str)
        .slot("loaderURL", Value::Null, Kind::Str)
        .slot("contentType", Value::str("application/x-shockwave-flash"), Kind::Str)
        .slot("isURLInaccessible", Value::Bool(false), Kind::Bool)
        .build();
}

fn memory(vm: &Vm) -> u32 {
    (vm.objects.len() * 200).min(u32::MAX as usize) as u32
}

fn register_ui(vm: &mut Vm) {
    let mut builder = vm.define("flash.ui", "Keyboard", "Object");
    for (name, code) in KEYS {
        builder = builder.constant(name, Value::Uint(*code as u32));
    }
    for letter in b'A'..=b'Z' {
        builder = builder.constant(&(letter as char).to_string(), letter as u32);
    }
    for digit in 0..10u32 {
        builder = builder.constant(&format!("NUMBER_{digit}"), 48 + digit);
        builder = builder.constant(&format!("NUMPAD_{digit}"), 96 + digit);
    }
    for f in 1..=15u32 {
        builder = builder.constant(&format!("F{f}"), 111 + f);
    }
    builder
        .static_accessor("capsLock", |_, _, _| Ok(false.into()), None)
        .static_accessor("numLock", |_, _, _| Ok(true.into()), None)
        .static_method("isAccessible", |_, _, _| Ok(false.into()))
        .build();
    vm.define("flash.ui", "KeyLocation", "Object")
        .constant("STANDARD", 0u32)
        .constant("LEFT", 1u32)
        .constant("RIGHT", 2u32)
        .constant("NUM_PAD", 3u32)
        .build();
    vm.define("flash.ui", "MouseCursor", "Object")
        .constants(&[
            ("ARROW", "arrow"),
            ("AUTO", "auto"),
            ("BUTTON", "button"),
            ("HAND", "hand"),
            ("IBEAM", "ibeam"),
        ])
        .build();
    vm.define("flash.ui", "Mouse", "Object")
        .static_accessor(
            "cursor",
            |vm, _, _| Ok(host(vm).kept.get("cursor").cloned().unwrap_or(Value::str("auto"))),
            Some(|vm, _, args| {
                let cursor = text_arg(vm, args, 0)?;
                host(vm).kept.insert("cursor", Value::Str(cursor));
                Ok(Value::Undefined)
            }),
        )
        .static_accessor("supportsCursor", |_, _, _| Ok(true.into()), None)
        .static_accessor("supportsNativeCursor", |_, _, _| Ok(false.into()), None)
        .static_method("hide", |vm, _, _| {
            host(vm).kept.insert("hidden", Value::Bool(true));
            Ok(Value::Undefined)
        })
        .static_method("show", |vm, _, _| {
            host(vm).kept.remove("hidden");
            Ok(Value::Undefined)
        })
        .static_method("registerCursor", nothing)
        .static_method("unregisterCursor", nothing)
        .build();
    let mut builder = vm.define("flash.ui", "ContextMenuBuiltInItems", "Object");
    for name in ["forwardAndBack", "loop", "play", "print", "quality", "rewind", "save", "zoom"] {
        builder = builder.slot(name, Value::Bool(true), Kind::Bool);
    }
    builder.build();
    vm.define("flash.ui", "ContextMenu", "EventDispatcher")
        .slot("customItems", Value::Null, Kind::Any)
        .slot("builtInItems", Value::Null, Kind::Any)
        .slot("link", Value::Null, Kind::Any)
        .slot("clipboardMenu", Value::Bool(false), Kind::Bool)
        .slot("clipboardItems", Value::Null, Kind::Any)
        .init(|vm, this, _| {
            let items = vm.new_array(Vec::new());
            set(vm, this, "customItems", items)?;
            let built_in = Value::Object(vm.alloc(vm.native_class("ContextMenuBuiltInItems")));
            set(vm, this, "builtInItems", built_in)
        })
        .method("hideBuiltInItems", |vm, this, _| {
            let items = crate::events::get(vm, this, "builtInItems")?;
            if let Value::Object(items) = items {
                vm.get_mut(items).slots.fill(Value::Bool(false));
            }
            Ok(Value::Undefined)
        })
        .build();
    vm.define("flash.ui", "ContextMenuItem", "EventDispatcher")
        .slot("caption", Value::str(""), Kind::Str)
        .slot("separatorBefore", Value::Bool(false), Kind::Bool)
        .slot("enabled", Value::Bool(true), Kind::Bool)
        .slot("visible", Value::Bool(true), Kind::Bool)
        .init(|vm, this, args| {
            let names = ["caption", "separatorBefore", "enabled", "visible"];
            for (name, value) in names.iter().zip(args) {
                set(vm, this, name, value.clone())?;
            }
            Ok(Value::Undefined)
        })
        .build();
}

/// Describes the main movie to scripts.
pub fn start(vm: &mut Vm, library: usize) {
    let info = Value::Object(vm.alloc(vm.native_class("LoaderInfo")));
    let player = host(vm);
    let (width, height, rate) = (player.width, player.height, player.frame_rate);
    let (version, size) = {
        let library = &player.libraries[library];
        (library.version, library.size)
    };
    let parameters = Value::Object(vm.new_object());
    let shared = Value::Object(vm.alloc(vm.native_class("EventDispatcher")));
    for (name, value) in [
        ("width", Value::Number(width)),
        ("height", Value::Number(height)),
        ("frameRate", Value::Number(rate)),
        ("swfVersion", Value::from(version as i32)),
        ("bytesLoaded", Value::from(size)),
        ("bytesTotal", Value::from(size)),
        ("url", Value::str("file:///game.swf")),
        ("loaderURL", Value::str("file:///game.swf")),
        ("parameters", parameters),
        ("sharedEvents", shared),
    ] {
        // These are plain variables, so setting them cannot fail.
        let _ = set(vm, &info, name, value);
    }
    host(vm).kept.insert("loaderInfo", info);
}
