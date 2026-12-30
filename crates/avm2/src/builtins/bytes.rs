//! ByteArray.

use std::io::{Read, Write};

use super::{arg, int_arg, text_arg};
use crate::value::{Str, Value};
use crate::vm::{Bytes, MAX_BYTES, Native, Res, Throw, Vm};

/// Largest result of unpacking compressed data.
const MAX_UNPACKED: u64 = 1 << 28;

pub fn register(vm: &mut Vm) {
    for name in ["IDataInput", "IDataOutput", "IExternalizable"] {
        vm.define("flash.utils", name, "Object").interface().build();
    }
    vm.define("flash.utils", "ByteArray", "Object")
        .implements(&["IDataInput", "IDataOutput"])
        .dynamic()
        .alloc(|| Native::Bytes(Box::default()))
        .init(|vm, this, _| {
            if let (Some(class), Some(hooks)) = (vm.class_of(this), vm.hooks)
                && let Some(data) = (hooks.embedded)(vm, class)
            {
                own(vm, this)?.data = data;
            }
            Ok(Value::Undefined)
        })
        .accessor("length", |vm, t, _| Ok(own(vm, t)?.data.len().into()), set_length)
        .accessor("position", |vm, t, _| Ok(own(vm, t)?.pos.into()), |vm, t, a| {
            let pos = int_arg(vm, a, 0, 0)? as u32 as usize;
            own(vm, t)?.pos = pos;
            Ok(Value::Undefined)
        })
        .getter("bytesAvailable", |vm, t, _| {
            let bytes = own(vm, t)?;
            Ok(bytes.data.len().saturating_sub(bytes.pos).into())
        })
        .accessor(
            "endian",
            |vm, t, _| {
                let little = own(vm, t)?.little_endian;
                Ok(Value::str(if little { "littleEndian" } else { "bigEndian" }))
            },
            |vm, t, a| {
                let little = match &*text_arg(vm, a, 0)? {
                    "littleEndian" => true,
                    "bigEndian" => false,
                    _ => {
                        let message = "Parameter endian must be one of the accepted values.";
                        return Err(vm.error("ArgumentError", 2008, message));
                    }
                };
                own(vm, t)?.little_endian = little;
                Ok(Value::Undefined)
            },
        )
        .accessor(
            "objectEncoding",
            |vm, t, _| Ok(Value::Uint(if own(vm, t)?.old_objects { 0 } else { 3 })),
            |vm, t, a| {
                let version = int_arg(vm, a, 0, 3)?;
                if version != 0 && version != 3 {
                    let message = "Parameter objectEncoding must be one of the accepted values.";
                    return Err(vm.error("ArgumentError", 2008, message));
                }
                own(vm, t)?.old_objects = version == 0;
                Ok(Value::Undefined)
            },
        )
        .static_accessor("defaultObjectEncoding", |_, _, _| Ok(3u32.into()), Some(super::nothing))
        .method("writeObject", super::amf::write_object)
        .method("readObject", super::amf::read_object)
        .method("clear", |vm, t, _| {
            let bytes = own(vm, t)?;
            bytes.data = Vec::new();
            bytes.pos = 0;
            Ok(Value::Undefined)
        })
        .method("readByte", |vm, t, _| Ok((take::<1>(vm, t)?[0] as i8 as i32).into()))
        .method("readUnsignedByte", |vm, t, _| Ok((take::<1>(vm, t)?[0] as u32).into()))
        .method("readBoolean", |vm, t, _| Ok((take::<1>(vm, t)?[0] != 0).into()))
        .method("readShort", |vm, t, _| Ok((i16::from_be_bytes(take(vm, t)?) as i32).into()))
        .method("readUnsignedShort", |vm, t, _| Ok((u16::from_be_bytes(take(vm, t)?) as u32).into()))
        .method("readInt", |vm, t, _| Ok(i32::from_be_bytes(take(vm, t)?).into()))
        .method("readUnsignedInt", |vm, t, _| Ok(u32::from_be_bytes(take(vm, t)?).into()))
        .method("readFloat", |vm, t, _| Ok((f32::from_be_bytes(take(vm, t)?) as f64).into()))
        .method("readDouble", |vm, t, _| Ok(f64::from_be_bytes(take(vm, t)?).into()))
        .method("readUTF", |vm, t, _| {
            let count = u16::from_be_bytes(take(vm, t)?) as usize;
            read_text(vm, t, count)
        })
        .method("readUTFBytes", |vm, t, a| {
            let count = int_arg(vm, a, 0, 0)? as u32 as usize;
            read_text(vm, t, count)
        })
        .method("readMultiByte", |vm, t, a| {
            let count = int_arg(vm, a, 0, 0)? as u32 as usize;
            read_text(vm, t, count)
        })
        .method("readBytes", read_bytes)
        .method("writeByte", |vm, t, a| {
            let byte = int_arg(vm, a, 0, 0)? as u8;
            put(vm, t, &[byte])
        })
        .method("writeBoolean", |vm, t, a| put(vm, t, &[arg(a, 0).to_bool() as u8]))
        .method("writeShort", |vm, t, a| {
            let value = int_arg(vm, a, 0, 0)? as i16;
            put_number(vm, t, value.to_be_bytes())
        })
        .method("writeInt", |vm, t, a| {
            let value = int_arg(vm, a, 0, 0)?;
            put_number(vm, t, value.to_be_bytes())
        })
        .method("writeUnsignedInt", |vm, t, a| {
            let value = int_arg(vm, a, 0, 0)?;
            put_number(vm, t, value.to_be_bytes())
        })
        .method("writeFloat", |vm, t, a| {
            let value = vm.to_number(&arg(a, 0))? as f32;
            put_number(vm, t, value.to_be_bytes())
        })
        .method("writeDouble", |vm, t, a| {
            let value = vm.to_number(&arg(a, 0))?;
            put_number(vm, t, value.to_be_bytes())
        })
        .method("writeUTF", |vm, t, a| {
            let text = text_arg(vm, a, 0)?;
            let Ok(length) = u16::try_from(text.len()) else {
                return Err(vm.error("RangeError", 2006, "The supplied index is out of bounds."));
            };
            put_number(vm, t, length.to_be_bytes())?;
            put(vm, t, text.as_bytes())
        })
        .method("writeUTFBytes", |vm, t, a| {
            let text = text_arg(vm, a, 0)?;
            put(vm, t, text.as_bytes())
        })
        .method("writeMultiByte", |vm, t, a| {
            let text = text_arg(vm, a, 0)?;
            put(vm, t, text.as_bytes())
        })
        .method("writeBytes", write_bytes)
        .method("compress", |vm, t, a| {
            let raw = is_raw(vm, a)?;
            compress(vm, t, raw)
        })
        .method("deflate", |vm, t, _| compress(vm, t, true))
        .method("uncompress", |vm, t, a| {
            let raw = is_raw(vm, a)?;
            uncompress(vm, t, raw)
        })
        .method("inflate", |vm, t, _| uncompress(vm, t, true))
        .method("toString", |vm, t, _| {
            let data = &own(vm, t)?.data;
            let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
            Ok(String::from_utf8_lossy(data).into_owned().into())
        })
        .build();
    vm.define("flash.utils", "Endian", "Object")
        .constants(&[("BIG_ENDIAN", "bigEndian"), ("LITTLE_ENDIAN", "littleEndian")])
        .build();
    vm.define("flash.utils", "CompressionAlgorithm", "Object")
        .constants(&[("DEFLATE", "deflate"), ("LZMA", "lzma"), ("ZLIB", "zlib")])
        .build();
}

pub fn own<'a>(vm: &'a mut Vm, value: &Value) -> Res<&'a mut Bytes> {
    let is_bytes = value.object().is_some_and(|o| matches!(vm.get(o).native, Native::Bytes(_)));
    if !is_bytes {
        return Err(vm.type_error(2007, "Parameter bytes must be non-null."));
    }
    match value.object().map(|o| &mut vm.get_mut(o).native) {
        Some(Native::Bytes(bytes)) => Ok(bytes),
        _ => Err(Throw::Fatal("a ByteArray was expected".into())),
    }
}

fn set_length(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let length = int_arg(vm, args, 0, 0)? as u32 as usize;
    if length > MAX_BYTES {
        return Err(vm.error("MemoryError", 1000, "The system is out of memory."));
    }
    let bytes = own(vm, this)?;
    bytes.data.resize(length, 0);
    bytes.pos = bytes.pos.min(length);
    Ok(Value::Undefined)
}

fn end_of_file(vm: &mut Vm) -> Throw {
    vm.error("EOFError", 2030, "End of file was encountered.")
}

/// Reads bytes and puts them in big endian order.
fn take<const N: usize>(vm: &mut Vm, this: &Value) -> Res<[u8; N]> {
    let bytes = own(vm, this)?;
    let pos = bytes.pos;
    let Some(slice) = pos.checked_add(N).and_then(|end| bytes.data.get(pos..end)) else {
        return Err(end_of_file(vm));
    };
    let mut out = [0; N];
    out.copy_from_slice(slice);
    if bytes.little_endian {
        out.reverse();
    }
    bytes.pos += N;
    Ok(out)
}

fn read_text(vm: &mut Vm, this: &Value, count: usize) -> Res<Value> {
    let bytes = own(vm, this)?;
    let pos = bytes.pos;
    let Some(slice) = pos.checked_add(count).and_then(|end| bytes.data.get(pos..end)) else {
        return Err(end_of_file(vm));
    };
    // Text stops at the first zero byte, but all of it counts as read.
    let slice = slice.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(slice);
    let end = slice.iter().position(|b| *b == 0).unwrap_or(slice.len());
    let text = Str::from(String::from_utf8_lossy(&slice[..end]).into_owned());
    bytes.pos += count;
    Ok(text.into())
}

pub fn put(vm: &mut Vm, this: &Value, data: &[u8]) -> Res<Value> {
    let bytes = own(vm, this)?;
    let end = bytes.pos.saturating_add(data.len());
    if end > MAX_BYTES {
        return Err(vm.error("MemoryError", 1000, "The system is out of memory."));
    }
    if end > bytes.data.len() {
        bytes.data.resize(end, 0);
    }
    bytes.data[bytes.pos..end].copy_from_slice(data);
    bytes.pos = end;
    Ok(Value::Undefined)
}

fn put_number<const N: usize>(vm: &mut Vm, this: &Value, mut data: [u8; N]) -> Res<Value> {
    if own(vm, this)?.little_endian {
        data.reverse();
    }
    put(vm, this, &data)
}

fn read_bytes(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let offset = int_arg(vm, args, 1, 0)? as u32 as usize;
    let count = int_arg(vm, args, 2, 0)? as u32 as usize;
    let bytes = own(vm, this)?;
    let available = bytes.data.len().saturating_sub(bytes.pos);
    let count = if count == 0 { available } else { count };
    if count > available {
        return Err(end_of_file(vm));
    }
    let data = bytes.data[bytes.pos.min(bytes.data.len())..][..count].to_vec();
    bytes.pos += count;
    let target = arg(args, 0);
    let target = own(vm, &target)?;
    let end = offset.saturating_add(count);
    if end > MAX_BYTES {
        return Err(vm.error("MemoryError", 1000, "The system is out of memory."));
    }
    if end > target.data.len() {
        target.data.resize(end, 0);
    }
    target.data[offset..end].copy_from_slice(&data);
    Ok(Value::Undefined)
}

fn write_bytes(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let offset = int_arg(vm, args, 1, 0)? as u32 as usize;
    let count = int_arg(vm, args, 2, 0)? as u32 as usize;
    let source = arg(args, 0);
    let source = own(vm, &source)?;
    let from = offset.min(source.data.len());
    let to = if count == 0 { source.data.len() } else { from.saturating_add(count) };
    let Some(data) = source.data.get(from..to).map(<[u8]>::to_vec) else {
        return Err(vm.error("RangeError", 2006, "The supplied index is out of bounds."));
    };
    put(vm, this, &data)
}

fn is_raw(vm: &mut Vm, args: &[Value]) -> Res<bool> {
    Ok(!args.is_empty() && &*text_arg(vm, args, 0)? == "deflate")
}

fn compress(vm: &mut Vm, this: &Value, raw: bool) -> Res<Value> {
    use flate2::Compression;
    let bytes = own(vm, this)?;
    let result = if raw {
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&bytes.data).and_then(|()| encoder.finish())
    } else {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&bytes.data).and_then(|()| encoder.finish())
    };
    if let Ok(data) = result {
        bytes.pos = data.len();
        bytes.data = data;
    }
    Ok(Value::Undefined)
}

fn uncompress(vm: &mut Vm, this: &Value, raw: bool) -> Res<Value> {
    let bytes = own(vm, this)?;
    let mut out = Vec::new();
    let result = if raw {
        flate2::read::DeflateDecoder::new(&bytes.data[..]).take(MAX_UNPACKED).read_to_end(&mut out)
    } else {
        flate2::read::ZlibDecoder::new(&bytes.data[..]).take(MAX_UNPACKED).read_to_end(&mut out)
    };
    if result.is_err() {
        let message = "There was an error decompressing the data.";
        return Err(vm.error("IOError", 2058, message));
    }
    bytes.data = out;
    bytes.pos = 0;
    Ok(Value::Undefined)
}
