//! flash.filters, and what they do to pixels.

use rp_avm2::builtins::{arg, array};
use rp_avm2::{Kind as Type, Res, Value, Vm};
use rp_swf::Filter;
use tiny_skia::{BlendMode, Pixmap, PixmapPaint, Transform};

use crate::events::{get, set};

/// Widest blur we will do, so that a script cannot stall the player.
const MAX_BLUR: f32 = 255.0;

pub fn blend_mode(name: &str) -> BlendMode {
    match name {
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "lighten" => BlendMode::Lighten,
        "darken" => BlendMode::Darken,
        "difference" | "subtract" | "invert" => BlendMode::Difference,
        "add" => BlendMode::Plus,
        "overlay" => BlendMode::Overlay,
        "hardlight" => BlendMode::HardLight,
        "erase" => BlendMode::DestinationOut,
        "alpha" => BlendMode::DestinationIn,
        _ => BlendMode::SourceOver,
    }
}

/// Name of a blend mode number used in SWF files.
pub fn blend_name(number: u8) -> &'static str {
    const NAMES: [&str; 13] = [
        "layer",
        "multiply",
        "screen",
        "lighten",
        "darken",
        "difference",
        "add",
        "subtract",
        "invert",
        "alpha",
        "erase",
        "overlay",
        "hardlight",
    ];
    match number {
        2..=14 => NAMES[number as usize - 2],
        _ => "normal",
    }
}

struct Class {
    name: &'static str,
    fields: &'static [(&'static str, f64)],
}

const CLASSES: &[Class] = &[
    Class { name: "BlurFilter", fields: &[("blurX", 4.0), ("blurY", 4.0), ("quality", 1.0)] },
    Class {
        name: "GlowFilter",
        fields: &[
            ("color", 16_711_680.0),
            ("alpha", 1.0),
            ("blurX", 6.0),
            ("blurY", 6.0),
            ("strength", 2.0),
            ("quality", 1.0),
            ("inner", 0.0),
            ("knockout", 0.0),
        ],
    },
    Class {
        name: "DropShadowFilter",
        fields: &[
            ("distance", 4.0),
            ("angle", 45.0),
            ("color", 0.0),
            ("alpha", 1.0),
            ("blurX", 4.0),
            ("blurY", 4.0),
            ("strength", 1.0),
            ("quality", 1.0),
            ("inner", 0.0),
            ("knockout", 0.0),
            ("hideObject", 0.0),
        ],
    },
    Class {
        name: "BevelFilter",
        fields: &[
            ("distance", 4.0),
            ("angle", 45.0),
            ("highlightColor", 16_777_215.0),
            ("highlightAlpha", 1.0),
            ("shadowColor", 0.0),
            ("shadowAlpha", 1.0),
            ("blurX", 4.0),
            ("blurY", 4.0),
            ("strength", 1.0),
            ("quality", 1.0),
        ],
    },
];

const FLAGS: [&str; 3] = ["inner", "knockout", "hideObject"];
const WHOLE: [&str; 4] = ["quality", "color", "highlightColor", "shadowColor"];

pub fn register(vm: &mut Vm) {
    vm.define("flash.filters", "BitmapFilter", "Object")
        .method("clone", |vm, this, _| {
            let Value::Object(o) = this else { return Ok(Value::Null) };
            let (class, slots) = (vm.get(*o).vt.class, vm.get(*o).slots.clone());
            let copy = vm.alloc(class);
            vm.get_mut(copy).slots = slots;
            Ok(Value::Object(copy))
        })
        .build();
    vm.define("flash.filters", "BitmapFilterQuality", "Object")
        .constant("LOW", 1)
        .constant("MEDIUM", 2)
        .constant("HIGH", 3)
        .build();
    vm.define("flash.filters", "BitmapFilterType", "Object")
        .constants(&[("FULL", "full"), ("INNER", "inner"), ("OUTER", "outer")])
        .build();
    for class in CLASSES {
        let mut builder = vm.define("flash.filters", class.name, "BitmapFilter").init(init);
        for (name, default) in class.fields {
            let (value, kind) = if FLAGS.contains(name) {
                (Value::Bool(*default != 0.0), Type::Bool)
            } else if WHOLE.contains(name) {
                (Value::Uint(*default as u32), Type::Uint)
            } else {
                (Value::Number(*default), Type::Number)
            };
            builder = builder.slot(name, value, kind);
        }
        if class.name == "BevelFilter" {
            builder = builder
                .slot("type", Value::str("inner"), Type::Str)
                .slot("knockout", Value::Bool(false), Type::Bool);
        }
        builder.build();
    }
    vm.define("flash.filters", "ColorMatrixFilter", "BitmapFilter")
        .slot("matrix", Value::Null, Type::Any)
        .init(|vm, this, args| {
            let matrix = match arg(args, 0) {
                Value::Object(o) => Value::Object(o),
                _ => {
                    let diagonal = |i: usize| Value::Number((i % 6 == 0) as u8 as f64);
                    vm.new_array((0..20).map(diagonal).collect())
                }
            };
            set(vm, this, "matrix", matrix)
        })
        .build();
    // These can be created and assigned, but change nothing on screen.
    for (name, fields) in [
        (
            "ConvolutionFilter",
            &["matrixX", "matrixY", "matrix", "divisor", "bias", "preserveAlpha", "clamp", "color", "alpha"][..],
        ),
        (
            "DisplacementMapFilter",
            &["mapBitmap", "mapPoint", "componentX", "componentY", "scaleX", "scaleY", "mode", "color", "alpha"],
        ),
        (
            "GradientGlowFilter",
            &["distance", "angle", "colors", "alphas", "ratios", "blurX", "blurY", "strength", "quality", "type", "knockout"],
        ),
        (
            "GradientBevelFilter",
            &["distance", "angle", "colors", "alphas", "ratios", "blurX", "blurY", "strength", "quality", "type", "knockout"],
        ),
    ] {
        let mut builder = vm.define("flash.filters", name, "BitmapFilter").init(|vm, this, args| {
            if let Value::Object(o) = this {
                for (slot, value) in vm.get_mut(*o).slots.iter_mut().zip(args) {
                    *slot = value.clone();
                }
            }
            Ok(Value::Undefined)
        });
        for field in fields {
            builder = builder.slot(field, Value::Null, Type::Any);
        }
        builder.build();
    }
}

fn init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let class = CLASSES.iter().find(|c| vm.is_native(this, c.name));
    for ((name, _), value) in class.iter().flat_map(|c| c.fields).zip(args) {
        set(vm, this, name, value.clone())?;
    }
    Ok(Value::Undefined)
}

/// Turns a filter object into its settings.
pub fn read(vm: &mut Vm, value: &Value) -> Res<Option<Filter>> {
    let number = |vm: &mut Vm, name: &str| -> Res<f32> {
        let value = get(vm, value, name)?;
        Ok(vm.to_number(&value)? as f32)
    };
    if vm.is_native(value, "BlurFilter") {
        let (x, y) = (number(vm, "blurX")?, number(vm, "blurY")?);
        return Ok(Some(Filter::Blur { x, y, quality: number(vm, "quality")? as u8 }));
    }
    let shadow = vm.is_native(value, "DropShadowFilter");
    if shadow || vm.is_native(value, "GlowFilter") {
        let color = get(vm, value, "color")?;
        let color = vm.to_i32(&color)? as u32;
        let alpha = number(vm, "alpha")? as f64;
        return Ok(Some(Filter::Shadow {
            color: crate::graphics::color(color, alpha),
            x: number(vm, "blurX")?,
            y: number(vm, "blurY")?,
            angle: if shadow { number(vm, "angle")?.to_radians() } else { 0.0 },
            distance: if shadow { number(vm, "distance")? } else { 0.0 },
            strength: number(vm, "strength")?,
            inner: get(vm, value, "inner")?.to_bool(),
            knockout: get(vm, value, "knockout")?.to_bool(),
            hide_object: shadow && get(vm, value, "hideObject")?.to_bool(),
            quality: number(vm, "quality")? as u8,
            glow: !shadow,
        }));
    }
    if vm.is_native(value, "ColorMatrixFilter") {
        let list = get(vm, value, "matrix")?;
        let mut matrix = Box::new([0.0; 20]);
        for (slot, item) in matrix.iter_mut().zip(array::items(vm, &list).unwrap_or_default()) {
            *slot = vm.to_number(&item)? as f32;
        }
        return Ok(Some(Filter::ColorMatrix(matrix)));
    }
    Ok(None)
}

/// Creates the script object for a filter placed by a timeline.
pub fn write(vm: &mut Vm, filter: &Filter) -> Res<Option<Value>> {
    let number = |n: f32| Value::Number(n as f64);
    let (class, args) = match filter {
        Filter::Blur { x, y, quality } => {
            ("BlurFilter", vec![number(*x), number(*y), Value::Int(*quality as i32)])
        }
        Filter::Shadow {
            color,
            x,
            y,
            angle,
            distance,
            strength,
            inner,
            knockout,
            hide_object,
            quality,
            glow,
        } => {
            let [r, g, b, a] = *color;
            let rgb = Value::Uint((r as u32) << 16 | (g as u32) << 8 | b as u32);
            let mut args = vec![
                number(*distance),
                number(angle.to_degrees()),
                rgb,
                Value::Number(a as f64 / 255.0),
                number(*x),
                number(*y),
                number(*strength),
                Value::Int(*quality as i32),
                Value::Bool(*inner),
                Value::Bool(*knockout),
                Value::Bool(*hide_object),
            ];
            if *glow {
                args = args[2..10].to_vec();
            }
            (if *glow { "GlowFilter" } else { "DropShadowFilter" }, args)
        }
        Filter::ColorMatrix(matrix) => {
            let list = vm.new_array(matrix.iter().map(|n| number(*n)).collect());
            ("ColorMatrixFilter", vec![list])
        }
        Filter::Other => return Ok(None),
    };
    vm.construct(vm.native_class(class), &args).map(Some)
}

/// How far a filter can paint outside the object, in pixels.
pub fn reach(filter: &Filter) -> f32 {
    let spread = |size: f32, quality: u8| {
        size.clamp(0.0, MAX_BLUR) / 2.0 * quality.clamp(1, 15) as f32 + 1.0
    };
    match filter {
        Filter::Blur { x, y, quality } => spread(x.max(*y), *quality),
        Filter::Shadow { x, y, quality, distance, .. } => {
            spread(x.max(*y), *quality) + distance.abs().min(1000.0)
        }
        _ => 0.0,
    }
}

/// Changes a layer. The scales say how large a pixel of the object is on it.
pub fn apply(layer: &mut Pixmap, filter: &Filter, scale_x: f32, scale_y: f32) {
    match filter {
        Filter::Blur { x, y, quality } => blur(layer, x * scale_x, y * scale_y, *quality),
        Filter::ColorMatrix(m) => {
            for pixel in layer.data_mut().as_chunks_mut::<4>().0 {
                let alpha = pixel[3].max(1) as f32;
                let old = [
                    pixel[0] as f32 * 255.0 / alpha,
                    pixel[1] as f32 * 255.0 / alpha,
                    pixel[2] as f32 * 255.0 / alpha,
                    pixel[3] as f32,
                ];
                let new: [f32; 4] = std::array::from_fn(|row| {
                    let m = &m[row * 5..row * 5 + 5];
                    let sum = m[0] * old[0] + m[1] * old[1] + m[2] * old[2] + m[3] * old[3] + m[4];
                    sum.clamp(0.0, 255.0)
                });
                let alpha = new[3] / 255.0;
                *pixel = [
                    (new[0] * alpha) as u8,
                    (new[1] * alpha) as u8,
                    (new[2] * alpha) as u8,
                    new[3] as u8,
                ];
            }
        }
        Filter::Shadow {
            color,
            x,
            y,
            angle,
            distance,
            strength,
            inner,
            knockout,
            hide_object,
            quality,
            ..
        } => {
            let mut shadow = layer.clone();
            if *inner {
                // An inner shadow comes from what is outside the object.
                shadow.data_mut().as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255 - p[3]);
            }
            for pixel in shadow.data_mut().as_chunks_mut::<4>().0 {
                *pixel = [0, 0, 0, pixel[3]];
            }
            blur(&mut shadow, x * scale_x, y * scale_y, *quality);
            for pixel in shadow.data_mut().as_chunks_mut::<4>().0 {
                let alpha = pixel[3] as f32 * strength;
                let alpha = alpha.min(255.0) * color[3] as f32 / 255.0;
                let part = |c: u8| (c as f32 * alpha / 255.0) as u8;
                *pixel = [part(color[0]), part(color[1]), part(color[2]), alpha as u8];
            }
            let offset = Transform::from_translate(
                angle.cos() * distance * scale_x,
                angle.sin() * distance * scale_y,
            );
            let mode = match (*inner, *knockout, *hide_object) {
                (true, true, _) => BlendMode::SourceIn,
                (true, false, _) => BlendMode::SourceAtop,
                (false, true, _) => BlendMode::SourceOut,
                (false, false, true) => BlendMode::Source,
                (false, false, false) => BlendMode::DestinationOver,
            };
            let paint = PixmapPaint { blend_mode: mode, ..PixmapPaint::default() };
            layer.draw_pixmap(0, 0, shadow.as_ref(), &paint, offset, None);
        }
        Filter::Other => {}
    }
}

/// Flash blurs by averaging along rows and columns, once per quality step.
fn blur(layer: &mut Pixmap, x: f32, y: f32, quality: u8) {
    let (width, height) = (layer.width() as usize, layer.height() as usize);
    let size = |n: f32| if n > 1.0 { n.min(MAX_BLUR).round() as usize } else { 0 };
    let (x, y) = (size(x), size(y));
    let data = layer.data_mut().as_chunks_mut::<4>().0;
    let mut line = Vec::new();
    for _ in 0..quality.clamp(1, 15) {
        if x > 1 {
            for row in data.chunks_exact_mut(width) {
                line.clear();
                line.extend_from_slice(row);
                average(&line, x, |i, pixel| row[i] = pixel);
            }
        }
        if y > 1 {
            for column in 0..width {
                line.clear();
                line.extend((0..height).map(|r| data[r * width + column]));
                average(&line, y, |i, pixel| data[i * width + column] = pixel);
            }
        }
    }
}

fn average(line: &[[u8; 4]], size: usize, mut out: impl FnMut(usize, [u8; 4])) {
    let before = size / 2;
    let after = size - before;
    let mut sum = [0u32; 4];
    let mut change = |sum: &mut [u32; 4], index: Option<usize>, add: bool| {
        if let Some(pixel) = index.and_then(|i| line.get(i)) {
            for (total, value) in sum.iter_mut().zip(pixel) {
                *total = if add { *total + *value as u32 } else { *total - *value as u32 };
            }
        }
    };
    for i in 0..after {
        change(&mut sum, Some(i), true);
    }
    for i in 0..line.len() {
        out(i, sum.map(|s| (s / size as u32) as u8));
        change(&mut sum, Some(i + after), true);
        change(&mut sum, i.checked_sub(before), false);
    }
}
