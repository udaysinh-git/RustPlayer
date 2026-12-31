//! Loader, LoaderInfo, ApplicationDomain and the flash.net classes that would
//! load files. Data that a movie already has can be opened. Nothing is ever
//! fetched, so every address leads to an error event.

use std::collections::BTreeMap;

use rp_avm2::builtins::{amf, arg, bytes, nothing, object_to_string, text_arg};
use rp_avm2::{Kind, Obj, PropName, Res, Str, Value, Vm};

use crate::bitmap::Surface;
use crate::display::{display_init, this_id};
use crate::events::{self, get, set};
use crate::stage::{self, Kind as NodeKind, host};

/// Most files that one game may open.
const MAX_FILES: usize = 2000;

/// Something given to Loader.loadBytes.
pub struct Load {
    loader: Value,
    data: Vec<u8>,
    domain: usize,
}

impl Load {
    /// The values to keep alive until this is done.
    pub fn values(&self) -> impl Iterator<Item = Value> {
        std::iter::once(self.loader.clone())
    }
}

/// Sends an event at the start of the next frame.
fn later(vm: &mut Vm, target: &Value, class: &str, kind: &str, rest: &[Value]) -> Res<()> {
    let event = events::make(vm, class, kind, false, rest)?;
    host(vm).later.push((target.clone(), event));
    Ok(())
}

/// Tells a script that an address could not be reached.
pub fn refuse(vm: &mut Vm, target: &Value, request: &Value) -> Res<Value> {
    if request.is_nothing() {
        return Err(vm.type_error(2007, "Parameter request must be non-null."));
    }
    let url = if vm.is_native(request, "URLRequest") {
        get(vm, request, "url")?
    } else {
        request.clone()
    };
    let url = vm.to_str(&url)?;
    host(vm).errors.push(format!("blocked a request for {url}"));
    let text = Value::from(format!("Error #2032: Stream Error. URL: {url}"));
    later(vm, target, "IOErrorEvent", "ioError", &[text, Value::Int(2032)])?;
    Ok(Value::Undefined)
}

/// Opens waiting files and sends waiting events.
pub fn run(vm: &mut Vm) -> Res<()> {
    for (target, event) in std::mem::take(&mut host(vm).later) {
        let result = events::dispatch(vm, &target, &event);
        stage::report(vm, result)?;
    }
    for load in std::mem::take(&mut host(vm).loads) {
        let loader = load.loader.clone();
        let info = get(vm, &loader, INFO)?;
        let result = open(vm, load, &info);
        if matches!(result, Ok(false)) {
            let text = Value::str("Error #2124: Loaded file is an unknown type.");
            let event =
                events::make(vm, "IOErrorEvent", "ioError", false, &[text, Value::Int(2124)])?;
            events::dispatch(vm, &info, &event)?;
            host(vm).errors.push("a loaded file is not a movie or an image".into());
        }
        stage::report(vm, result)?;
    }
    Ok(())
}

/// Returns false if the data is of no known type.
fn open(vm: &mut Vm, load: Load, info: &Value) -> Res<bool> {
    let Load { loader, data, domain } = load;
    let size = data.len();
    let Value::Object(info_object) = *info else { return Ok(true) };
    let id;
    if rp_swf::is_swf(&data) {
        let Ok(movie) = rp_swf::parse(&data) else { return Ok(false) };
        if host(vm).libraries.len() >= MAX_FILES {
            return Ok(false);
        }
        let (stage_size, rate) = (movie.stage, movie.frame_rate);
        let library = stage::load(vm, movie, domain)?;
        let width = (stage_size.x_max as f64 - stage_size.x_min as f64) / 20.0;
        let height = (stage_size.y_max as f64 - stage_size.y_min as f64) / 20.0;
        describe(vm, info, library, width, height, rate as f64)?;
        progress(vm, info, size)?;
        stage::run_scripts_of(vm, library, 0)?;
        id = stage::new_root(vm, library);
        host(vm).node_mut(id).info = Some(info_object);
        host(vm).loose.push(id);
    } else {
        let picture = rp_swf::decode_image(&data).ok().and_then(Surface::from_image);
        let Some(picture) = picture else { return Ok(false) };
        let (width, height) = {
            let surface = picture.borrow();
            (surface.pixels.width(), surface.pixels.height())
        };
        set(vm, info, "width", width.into())?;
        set(vm, info, "height", height.into())?;
        set(vm, info, "contentType", Value::str("image/png"))?;
        progress(vm, info, size)?;
        id = host(vm).add(NodeKind::Bitmap);
        let node = host(vm).node_mut(id);
        (node.picture, node.info) = (Some(picture), Some(info_object));
    }
    // As in Flash, the constructor of the file runs before it has a parent.
    stage::construct(vm, id)?;
    let content = host(vm).node(id).object.map_or(Value::Null, Value::Object);
    set(vm, info, CONTENT, content)?;
    let parent = this_id(vm, &loader)?;
    unload(vm, &loader, false)?;
    stage::insert_child(vm, parent, id, 0)?;
    host(vm).opened.push(info.clone());
    Ok(true)
}

fn progress(vm: &mut Vm, info: &Value, size: usize) -> Res<()> {
    events::send(vm, info, "open", false)?;
    for name in ["bytesLoaded", "bytesTotal"] {
        set(vm, info, name, size.into())?;
    }
    let size = Value::Number(size as f64);
    let event = events::make(vm, "ProgressEvent", "progress", false, &[size.clone(), size])?;
    events::dispatch(vm, info, &event)?;
    Ok(())
}

fn unload(vm: &mut Vm, loader: &Value, clear: bool) -> Res<()> {
    let id = this_id(vm, loader)?;
    for child in host(vm).node(id).children.clone() {
        if host(vm).has(child) {
            stage::remove_child(vm, child)?;
            host(vm).loose.retain(|l| *l != child);
        }
    }
    if clear {
        let info = get(vm, loader, INFO)?;
        set(vm, &info, CONTENT, Value::Null)?;
        events::send(vm, &info, "unload", false)?;
    }
    Ok(())
}

const INFO: &str = "contentLoaderInfo";
const CONTENT: &str = "\0content";
const DOMAIN: &str = "\0domain";
const VALUES: &str = "\0values";
const SAVE_NAME: &str = "\0name";

/// Fills in what a LoaderInfo says about a movie.
fn describe(
    vm: &mut Vm,
    info: &Value,
    library: usize,
    width: f64,
    height: f64,
    rate: f64,
) -> Res<()> {
    let (version, size, domain, as3) = {
        let library = &host(vm).libraries[library];
        (library.version, library.size, library.domain, library.as3)
    };
    let domain = wrap_domain(vm, domain);
    for (name, value) in [
        ("width", Value::Number(width)),
        ("height", Value::Number(height)),
        ("frameRate", Value::Number(rate)),
        ("swfVersion", Value::from(version as i32)),
        ("actionScriptVersion", Value::Uint(if as3 { 3 } else { 2 })),
        ("bytesLoaded", Value::from(size)),
        ("bytesTotal", Value::from(size)),
        ("applicationDomain", domain),
    ] {
        set(vm, info, name, value)?;
    }
    Ok(())
}

fn new_info(vm: &mut Vm) -> Res<Value> {
    let info = Value::Object(vm.alloc(vm.native_class("LoaderInfo")));
    let parameters = Value::Object(vm.new_object());
    let shared = Value::Object(vm.alloc(vm.native_class("EventDispatcher")));
    set(vm, &info, "parameters", parameters)?;
    set(vm, &info, "sharedEvents", shared)?;
    set(vm, &info, "url", Value::str("file:///game.swf"))?;
    set(vm, &info, "loaderURL", Value::str("file:///game.swf"))?;
    Ok(info)
}

/// Describes the main movie to scripts.
pub fn start(vm: &mut Vm, library: usize) {
    let player = host(vm);
    let (width, height, rate) = (player.width, player.height, player.frame_rate);
    // These are plain variables, so setting them cannot fail.
    if let Ok(info) = new_info(vm)
        && describe(vm, &info, library, width, height, rate).is_ok()
    {
        host(vm).kept.insert("loaderInfo", info);
    }
}

fn wrap_domain(vm: &mut Vm, domain: usize) -> Value {
    let object = Value::Object(vm.alloc(vm.native_class("ApplicationDomain")));
    // A plain variable again.
    let _ = set(vm, &object, DOMAIN, Value::from(domain));
    object
}

fn domain_of(vm: &mut Vm, value: &Value) -> Res<usize> {
    let domain = get(vm, value, DOMAIN)?;
    let domain = vm.to_i32(&domain)?.max(0) as usize;
    Ok(domain.min(vm.domain_count() - 1))
}

fn load_bytes(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let data = bytes::own(vm, &arg(args, 0))?.data.clone();
    let context = arg(args, 1);
    let mut chosen = Value::Null;
    if !context.is_nothing() {
        chosen = get(vm, &context, "applicationDomain")?;
        let parameters = get(vm, &context, "parameters")?;
        if !parameters.is_nothing() {
            let info = get(vm, this, INFO)?;
            set(vm, &info, "parameters", parameters)?;
        }
    }
    let domain = if chosen.is_nothing() {
        let own = vm.current_domain;
        vm.new_domain(own)
    } else {
        domain_of(vm, &chosen)?
    };
    host(vm).loads.push(Load { loader: this.clone(), data, domain });
    Ok(Value::Undefined)
}

fn not_a_container(vm: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    let message = "The Loader class does not implement this method.";
    Err(vm.error("IllegalOperationError", 2069, message))
}

fn definition(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Option<Value>> {
    let name = text_arg(vm, args, 0)?;
    let domain = domain_of(vm, this)?;
    vm.find_class(domain, &name)
}

fn missing(vm: &mut Vm, args: &[Value]) -> Res<Value> {
    let name = text_arg(vm, args, 0)?;
    Err(vm.error("ReferenceError", 1065, &format!("Variable {name} is not defined.")))
}

pub fn register(vm: &mut Vm) {
    register_info(vm);
    vm.define("flash.display", "Loader", "DisplayObjectContainer")
        .slot(INFO, Value::Null, Kind::Any)
        .init(|vm, this, _| {
            display_init(vm, this, &[])?;
            let info = new_info(vm)?;
            set(vm, &info, "loader", this.clone())?;
            set(vm, this, INFO, info)
        })
        .getter("content", |vm, this, _| {
            let info = get(vm, this, INFO)?;
            get(vm, &info, CONTENT)
        })
        .method("load", |vm, this, args| {
            let info = get(vm, this, INFO)?;
            refuse(vm, &info, &arg(args, 0))
        })
        .method("loadBytes", load_bytes)
        .method("close", nothing)
        .method("unload", |vm, this, _| {
            unload(vm, this, true)?;
            Ok(Value::Undefined)
        })
        .method("unloadAndStop", |vm, this, _| {
            unload(vm, this, true)?;
            Ok(Value::Undefined)
        })
        .method("addChild", not_a_container)
        .method("addChildAt", not_a_container)
        .method("removeChild", not_a_container)
        .method("removeChildAt", not_a_container)
        .method("setChildIndex", not_a_container)
        .build();
    vm.define("flash.system", "ApplicationDomain", "Object")
        .slot(DOMAIN, Value::Int(0), Kind::Int)
        .constant("MIN_DOMAIN_MEMORY_LENGTH", 1024u32)
        .init(|vm, this, args| {
            let parent = match arg(args, 0) {
                Value::Object(o) => domain_of(vm, &Value::Object(o))?,
                _ => 0,
            };
            let domain = vm.new_domain(parent);
            set(vm, this, DOMAIN, domain.into())
        })
        .static_accessor(
            "currentDomain",
            |vm, _, _| {
                let domain = vm.current_domain;
                Ok(wrap_domain(vm, domain))
            },
            None,
        )
        .getter("parentDomain", |vm, this, _| {
            let domain = domain_of(vm, this)?;
            let parent = vm.parent_domain(domain).filter(|p| *p > 0);
            Ok(parent.map_or(Value::Null, |p| wrap_domain(vm, p)))
        })
        .accessor(
            "domainMemory",
            |vm, _, _| Ok(vm.domain_memory.map_or(Value::Null, Value::Object)),
            |vm, _, args| {
                let memory = arg(args, 0);
                if memory.is_nothing() {
                    vm.domain_memory = None;
                    return Ok(Value::Undefined);
                }
                if bytes::own(vm, &memory)?.data.len() < 1024 {
                    return Err(vm.error("Error", 1504, "End of file."));
                }
                vm.domain_memory = memory.object();
                Ok(Value::Undefined)
            },
        )
        .method("getDefinition", |vm, this, args| match definition(vm, this, args)? {
            Some(value) => Ok(value),
            None => missing(vm, args),
        })
        .method("hasDefinition", |vm, this, args| {
            if arg(args, 0).is_nothing() {
                return Ok(false.into());
            }
            Ok(definition(vm, this, args)?.is_some().into())
        })
        .method("getQualifiedDefinitionNames", |vm, _, _| Ok(vm.new_vector(Kind::Str, Vec::new())))
        .build();
    let mut builder = vm.define("flash.system", "LoaderContext", "Object").init(|vm, this, args| {
        for (name, value) in
            ["checkPolicyFile", "applicationDomain", "securityDomain"].iter().zip(args)
        {
            set(vm, this, name, value.clone())?;
        }
        Ok(Value::Undefined)
    });
    for name in ["applicationDomain", "securityDomain", "parameters", "requestedContentParent"] {
        builder = builder.slot(name, Value::Null, Kind::Any);
    }
    for (name, start) in
        [("checkPolicyFile", false), ("allowCodeImport", true), ("allowLoadBytesCodeExecution", true)]
    {
        builder = builder.slot(name, Value::Bool(start), Kind::Bool);
    }
    builder.slot("imageDecodingPolicy", Value::str("onDemand"), Kind::Str).build();
    vm.define("flash.system", "SecurityDomain", "Object")
        .static_accessor(
            "currentDomain",
            |vm, _, _| Ok(Value::Object(vm.alloc(vm.native_class("SecurityDomain")))),
            None,
        )
        .build();
    vm.define("flash.system", "ImageDecodingPolicy", "Object")
        .constants(&[("ON_DEMAND", "onDemand"), ("ON_LOAD", "onLoad")])
        .build();
    register_net(vm);
}

fn register_info(vm: &mut Vm) {
    let mut builder = vm
        .define("flash.display", "LoaderInfo", "EventDispatcher")
        .slot(CONTENT, Value::Null, Kind::Any)
        .getter("content", |vm, this, _| {
            let content = get(vm, this, CONTENT)?;
            let player = host(vm);
            let main = player.kept.get("loaderInfo").and_then(Value::object);
            if !content.is_nothing() || main != this.object() {
                return Ok(content);
            }
            let root = player.root.and_then(|id| player.node(id).object);
            Ok(root.map_or(Value::Null, Value::Object))
        })
        .method("getLoaderInfoByDefinition", nothing)
        .method("toString", object_to_string);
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

// ----- flash.net -----

/// Reads `name=value&name=value` into a dynamic object.
fn decode(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = text_arg(vm, args, 0)?;
    for pair in text.split('&').filter(|p| !p.is_empty()) {
        let Some((name, value)) = pair.split_once('=') else {
            let message = "The String passed to URLVariables.decode() must be a URL-encoded query string containing name/value pairs.";
            return Err(vm.error("Error", 2101, message));
        };
        let value = Value::from(plain(value));
        set(vm, this, &plain(name), value)?;
    }
    Ok(Value::Undefined)
}

/// Undoes URL encoding.
fn plain(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        let hex = tail.get(..2).filter(|_| *first == b'%').and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                rest = &tail[2..];
            }
            None => out.push(if *first == b'+' { b' ' } else { *first }),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~*".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn entries(vm: &Vm, object: Obj) -> Vec<(Str, Value)> {
    let table = vm.get(object).table.as_ref();
    let shown = table.into_iter().flat_map(|t| t.iter()).filter(|e| e.enumerable);
    let pair = |e: &rp_avm2::value::Entry| match e.key.to_value() {
        Value::Str(name) => Some((name, e.value.clone())),
        _ => None,
    };
    shown.filter_map(pair).collect()
}

/// Largest amount of data one game can save.
const MAX_SAVES: usize = 10 << 20;

/// Files of saved data by name, as Flash Player would write them.
pub type Saves = BTreeMap<String, Vec<u8>>;

/// Turns one shared object into a file, to be stored by the app if it changed.
fn save(vm: &mut Vm, object: &Value) -> Res<bool> {
    let name = get(vm, object, SAVE_NAME)?;
    let name = vm.to_str(&name)?;
    let Value::Object(data) = get(vm, object, VALUES)? else { return Ok(true) };
    let version = get(vm, object, "objectEncoding")?;
    let old = vm.to_i32(&version)? == 0;
    // A game that saved nothing gets no file, but an old file must be emptied.
    let is_empty = entries(vm, data).is_empty() && !host(vm).saves.contains_key(&*name);
    if is_empty {
        return Ok(true);
    }
    let file = amf::save(vm, &name, data, old)?;
    let player = host(vm);
    if player.saves.get(&*name) == Some(&file) {
        return Ok(true);
    }
    let others = player.saves.iter().filter(|s| *s.0 != *name).map(|s| s.1.len()).sum::<usize>();
    if others + file.len() > MAX_SAVES {
        return Ok(false);
    }
    player.saves.insert(name.to_string(), file);
    if !player.unsaved.iter().any(|u| **u == *name) {
        player.unsaved.push(name.to_string());
    }
    Ok(true)
}

/// Saves every shared object the game has opened.
pub fn save_all(vm: &mut Vm) -> Res<()> {
    let Some(Value::Object(store)) = host(vm).kept.get("saves").cloned() else { return Ok(()) };
    for (_, object) in entries(vm, store) {
        save(vm, &object)?;
    }
    Ok(())
}

fn shared_object(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let name = text_arg(vm, args, 0)?;
    if name.is_empty() || name.contains(|c| "~%&\\;:\"',<>?# ".contains(c)) {
        return Err(vm.error("Error", 2134, "Cannot create SharedObject."));
    }
    let store = match host(vm).kept.get("saves").cloned() {
        Some(store) => store,
        None => {
            let store = Value::Object(vm.new_object());
            host(vm).kept.insert("saves", store.clone());
            store
        }
    };
    let key = PropName::public(&name);
    if vm.has_own(&store, &key) {
        return vm.get_property(&store, &key);
    }
    let object = Value::Object(vm.alloc(vm.native_class("SharedObject")));
    let data = match host(vm).saves.get(&*name).cloned() {
        Some(file) => amf::restore(vm, &file)?,
        None => vm.new_object(),
    };
    set(vm, &object, VALUES, Value::Object(data))?;
    set(vm, &object, SAVE_NAME, Value::Str(name))?;
    vm.set_property(&store, &key, object.clone())?;
    Ok(object)
}

fn register_net(vm: &mut Vm) {
    vm.define("flash.net", "URLVariables", "Object")
        .dynamic()
        .init(|vm, this, args| {
            if !arg(args, 0).is_nothing() {
                decode(vm, this, args)?;
            }
            Ok(Value::Undefined)
        })
        .method("decode", decode)
        .method("toString", |vm, this, _| {
            let Value::Object(o) = this else { return Ok(Value::Null) };
            let mut parts = Vec::new();
            for (name, value) in entries(vm, *o) {
                parts.push(format!("{}={}", encode(&name), encode(&vm.to_str(&value)?)));
            }
            Ok(Value::from(parts.join("&")))
        })
        .build();
    vm.define("flash.net", "URLLoader", "EventDispatcher")
        .slot("data", Value::Null, Kind::Any)
        .slot("dataFormat", Value::str("text"), Kind::Str)
        .slot("bytesLoaded", Value::Uint(0), Kind::Uint)
        .slot("bytesTotal", Value::Uint(0), Kind::Uint)
        .init(|vm, this, args| {
            if arg(args, 0).is_nothing() { Ok(Value::Undefined) } else { refuse(vm, this, &args[0]) }
        })
        .method("load", |vm, this, args| refuse(vm, this, &arg(args, 0)))
        .method("close", nothing)
        .build();
    vm.define("flash.net", "URLStream", "EventDispatcher")
        .slot("endian", Value::str("bigEndian"), Kind::Str)
        .slot("objectEncoding", Value::Uint(3), Kind::Uint)
        .getter("connected", |_, _, _| Ok(false.into()))
        .getter("bytesAvailable", |_, _, _| Ok(Value::Uint(0)))
        .method("load", |vm, this, args| refuse(vm, this, &arg(args, 0)))
        .method("close", nothing)
        .build();
    vm.define("flash.net", "FileReference", "EventDispatcher")
        .method("browse", |_, _, _| Ok(false.into()))
        .method("cancel", nothing)
        .method("download", nothing)
        .method("save", nothing)
        .build();
    vm.define("flash.net", "FileFilter", "Object")
        .slot("description", Value::Null, Kind::Str)
        .slot("extension", Value::Null, Kind::Str)
        .slot("macType", Value::Null, Kind::Str)
        .build();
    vm.define("flash.net", "ObjectEncoding", "Object")
        .constant("AMF0", 0u32)
        .constant("AMF3", 3u32)
        .constant("DEFAULT", 3u32)
        .build();
    vm.define("flash.net", "SharedObjectFlushStatus", "Object")
        .constants(&[("FLUSHED", "flushed"), ("PENDING", "pending")])
        .build();
    vm.define("flash.net", "SharedObject", "EventDispatcher")
        .slot(VALUES, Value::Null, Kind::Any)
        .slot(SAVE_NAME, Value::Null, Kind::Any)
        .slot("client", Value::Null, Kind::Any)
        .slot("objectEncoding", Value::Uint(3), Kind::Uint)
        .static_method("getLocal", shared_object)
        .static_method("getRemote", |_, _, _| Ok(Value::Null))
        .static_accessor("defaultObjectEncoding", |_, _, _| Ok(Value::Uint(3)), Some(nothing))
        .getter("data", |vm, this, _| get(vm, this, VALUES))
        .getter("size", |vm, this, _| {
            let Value::Object(data) = get(vm, this, VALUES)? else { return Ok(Value::Uint(0)) };
            if entries(vm, data).is_empty() {
                return Ok(Value::Uint(0));
            }
            let name = get(vm, this, SAVE_NAME)?;
            let name = vm.to_str(&name)?;
            Ok(amf::save(vm, &name, data, false)?.len().into())
        })
        .method("flush", |vm, this, _| {
            if save(vm, this)? {
                return Ok(Value::str("flushed"));
            }
            Err(vm.error("Error", 2130, "Unable to flush SharedObject."))
        })
        .method("clear", |vm, this, _| {
            if let Value::Object(o) = get(vm, this, VALUES)? {
                vm.get_mut(o).table = None;
            }
            Ok(Value::Undefined)
        })
        .method("setProperty", |vm, this, args| {
            let data = get(vm, this, VALUES)?;
            let name = text_arg(vm, args, 0)?;
            set(vm, &data, &name, arg(args, 1))
        })
        .method("setDirty", nothing)
        .method("close", nothing)
        .build();
    vm.define("flash.net", "NetConnection", "EventDispatcher")
        .slot("client", Value::Null, Kind::Any)
        .slot("objectEncoding", Value::Uint(3), Kind::Uint)
        .slot("proxyType", Value::str("none"), Kind::Str)
        .getter("connected", |_, _, _| Ok(false.into()))
        .getter("uri", |_, _, _| Ok(Value::Null))
        .method("connect", |vm, this, args| {
            let info = Value::Object(vm.new_object());
            let ok = arg(args, 0).is_nothing();
            let (code, level) = if ok {
                ("NetConnection.Connect.Success", "status")
            } else {
                ("NetConnection.Connect.Failed", "error")
            };
            set(vm, &info, "code", Value::str(code))?;
            set(vm, &info, "level", Value::str(level))?;
            later(vm, this, "NetStatusEvent", "netStatus", &[info])?;
            Ok(Value::Undefined)
        })
        .method("call", nothing)
        .method("addHeader", nothing)
        .method("close", nothing)
        .build();
}
