//! Classes for things RustPlayer does not have: web pages, cameras, video and
//! network connections. Games often check for them when they start, and carry
//! on without them when told that nothing is there.

use rp_avm2::builtins::{Function, arg, nothing};
use rp_avm2::{Kind, Res, Value, Vm};

use crate::events::set;

pub const FUNCTIONS: &[Function] = &[("flash.profiler", "showRedrawRegions", nothing)];

fn no_page(vm: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    let message = "The ExternalInterface is not available in this container. ExternalInterface \
                   requires Internet Explorer ActiveX, Firefox, Mozilla 1.7.5 and greater, or \
                   other browsers that support NPRuntime.";
    Err(vm.error("Error", 2067, message))
}

fn no_connection(vm: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    Err(vm.error("IOError", 2002, "Operation attempted on invalid socket."))
}

fn none(_: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    Ok(Value::Null)
}

fn no(_: &mut Vm, _: &Value, _: &[Value]) -> Res<Value> {
    Ok(Value::Bool(false))
}

pub fn register(vm: &mut Vm) {
    vm.define("flash.external", "ExternalInterface", "Object")
        .static_accessor("available", no, None)
        .static_accessor("marshallExceptions", no, Some(nothing))
        .static_accessor("objectID", none, None)
        .static_method("call", no_page)
        .static_method("addCallback", no_page)
        .build();
    vm.define("flash.accessibility", "Accessibility", "Object")
        .static_accessor("active", no, None)
        .static_method("updateProperties", nothing)
        .static_method("sendEvent", nothing)
        .build();
    vm.define("flash.accessibility", "AccessibilityImplementation", "Object").dynamic().build();
    vm.define("flash.accessibility", "AccessibilityProperties", "Object")
        .slot("name", Value::str(""), Kind::Str)
        .slot("description", Value::str(""), Kind::Str)
        .slot("shortcut", Value::str(""), Kind::Str)
        .slot("silent", Value::Bool(false), Kind::Bool)
        .slot("forceSimple", Value::Bool(false), Kind::Bool)
        .slot("noAutoLabeling", Value::Bool(false), Kind::Bool)
        .build();
    vm.define("flash.system", "IME", "EventDispatcher")
        .static_accessor("enabled", no, Some(nothing))
        .static_accessor("conversionMode", |_, _, _| Ok(Value::str("UNKNOWN")), Some(nothing))
        .static_method("doConversion", nothing)
        .static_method("setCompositionString", nothing)
        .build();
    vm.define("flash.printing", "PrintJob", "EventDispatcher")
        .static_accessor("isSupported", no, None)
        .method("start", no)
        .method("addPage", nothing)
        .method("send", nothing)
        .build();
    vm.define("flash.printing", "PrintJobOptions", "Object")
        .slot("printAsBitmap", Value::Bool(false), Kind::Bool)
        .init(|vm, this, args| match args.first() {
            Some(value) => set(vm, this, "printAsBitmap", value.clone()),
            None => Ok(Value::Undefined),
        })
        .build();

    // Nothing is ever recorded: a game sees a computer without these.
    vm.define("flash.media", "Camera", "EventDispatcher")
        .static_accessor("isSupported", no, None)
        .static_accessor("names", |vm, _, _| Ok(vm.new_array(Vec::new())), None)
        .static_method("getCamera", none)
        .build();
    vm.define("flash.media", "Microphone", "EventDispatcher")
        .static_accessor("isSupported", no, None)
        .static_accessor("names", |vm, _, _| Ok(vm.new_array(Vec::new())), None)
        .static_method("getMicrophone", none)
        .static_method("getEnhancedMicrophone", none)
        .build();
    register_video(vm);
    register_sockets(vm);
}

fn register_video(vm: &mut Vm) {
    vm.define("flash.media", "Video", "DisplayObject")
        .slot("smoothing", Value::Bool(false), Kind::Bool)
        .slot("deblocking", Value::Int(0), Kind::Int)
        .getter("videoWidth", |_, _, _| Ok(Value::Int(0)))
        .getter("videoHeight", |_, _, _| Ok(Value::Int(0)))
        .method("attachNetStream", nothing)
        .method("attachCamera", nothing)
        .method("clear", nothing)
        .init(|vm, this, _| crate::display::display_init(vm, this, &[]))
        .build();
    vm.define("flash.media", "StageVideoAvailability", "Object")
        .constants(&[("AVAILABLE", "available"), ("UNAVAILABLE", "unavailable")])
        .build();
    let mut builder = vm.define("flash.net", "NetStream", "EventDispatcher");
    for name in ["bytesLoaded", "bytesTotal"] {
        builder = builder.slot(name, Value::Uint(0), Kind::Uint);
    }
    for name in ["time", "bufferLength", "currentFPS", "liveDelay"] {
        builder = builder.slot(name, Value::Number(0.0), Kind::Number);
    }
    builder
        .slot("bufferTime", Value::Number(0.1), Kind::Number)
        .slot("checkPolicyFile", Value::Bool(false), Kind::Bool)
        .slot("client", Value::Null, Kind::Any)
        .slot("soundTransform", Value::Null, Kind::Any)
        .init(|vm, this, _| {
            set(vm, this, "client", this.clone())?;
            let sound = vm.construct(vm.native_class("SoundTransform"), &[])?;
            set(vm, this, "soundTransform", sound)
        })
        .method("play", |vm, this, _| {
            // Tell the game at once, so it does not wait for the video to end.
            let info = vm.new_object();
            let table = vm.get_mut(info).table_mut();
            table.set(rp_avm2::builtins::key("level"), Value::str("error"));
            table.set(rp_avm2::builtins::key("code"), Value::str("NetStream.Play.StreamNotFound"));
            let args = [Value::Object(info)];
            let event = crate::events::make(vm, "NetStatusEvent", "netStatus", false, &args)?;
            crate::events::dispatch(vm, this, &event)?;
            Ok(Value::Undefined)
        })
        .method("pause", nothing)
        .method("resume", nothing)
        .method("togglePause", nothing)
        .method("seek", nothing)
        .method("close", nothing)
        .method("dispose", nothing)
        .method("publish", nothing)
        .method("send", nothing)
        .method("attachAudio", nothing)
        .method("attachCamera", nothing)
        .method("receiveAudio", nothing)
        .method("receiveVideo", nothing)
        .build();
    vm.define("flash.net", "Responder", "Object")
        .slot("\0result", Value::Null, Kind::Any)
        .slot("\0status", Value::Null, Kind::Any)
        .init(|vm, this, args| {
            set(vm, this, "\0result", arg(args, 0))?;
            set(vm, this, "\0status", arg(args, 1))
        })
        .build();
}

/// Sockets that never connect. The error comes a moment later, as it would
/// for a server that is gone.
fn register_sockets(vm: &mut Vm) {
    for name in ["Socket", "XMLSocket"] {
        let mut builder = vm.define("flash.net", name, "EventDispatcher");
        if name == "Socket" {
            builder = builder.implements(&["IDataInput", "IDataOutput"]);
        }
        builder = builder
            .slot("timeout", Value::Uint(20000), Kind::Uint)
            .slot("endian", Value::str("bigEndian"), Kind::Str)
            .slot("objectEncoding", Value::Uint(3), Kind::Uint)
            .getter("connected", no)
            .getter("bytesAvailable", |_, _, _| Ok(Value::Uint(0)))
            .getter("bytesPending", |_, _, _| Ok(Value::Uint(0)))
            .init(|vm, this, args| {
                let host = arg(args, 0);
                if host.is_nothing() { Ok(Value::Undefined) } else { fail_later(vm, this, args) }
            })
            .method("connect", fail_later)
            .method("close", no_connection);
        for method in [
            "flush", "send", "readBoolean", "readByte", "readBytes", "readDouble", "readFloat", "readInt",
            "readMultiByte", "readObject", "readShort", "readUTF", "readUTFBytes", "readUnsignedByte",
            "readUnsignedInt", "readUnsignedShort", "writeBoolean", "writeByte", "writeBytes",
            "writeDouble", "writeFloat", "writeInt", "writeMultiByte", "writeObject", "writeShort",
            "writeUTF", "writeUTFBytes", "writeUnsignedInt",
        ] {
            builder = builder.method(method, no_connection);
        }
        builder.build();
    }
}

fn fail_later(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let address = vm.to_str(&arg(args, 0))?;
    let port = vm.to_str(&arg(args, 1))?;
    crate::stage::host(vm).errors.push(format!("blocked a connection to {address}:{port}"));
    let fail = vm.native_function("fail", |vm, _, args| {
        let text = Value::str("Error #2031: Socket Error.");
        let event =
            crate::events::make(vm, "IOErrorEvent", "ioError", false, &[text, Value::Int(2031)])?;
        crate::events::dispatch(vm, &arg(args, 0), &event)?;
        Ok(Value::Undefined)
    });
    crate::time::call_later(vm, fail, vec![this.clone()]);
    Ok(Value::Undefined)
}
