//! flash.geom: Point, Rectangle, Matrix and ColorTransform.
//!
//! Their fields are plain slots, numbered in the order they are declared.

use rp_avm2::builtins::{arg, number_arg};
use rp_avm2::value::number_to_string;
use rp_avm2::{Kind, NativeFn, Res, Value, Vm};
use rp_swf::{ColorTransform, Matrix};

pub fn field(vm: &Vm, value: &Value, slot: usize) -> f64 {
    let slot = value.object().and_then(|o| vm.get(o).slots.get(slot));
    match slot {
        Some(Value::Number(n)) => *n,
        Some(Value::Int(i)) => *i as f64,
        _ => 0.0,
    }
}

pub fn fields<const N: usize>(vm: &Vm, value: &Value) -> [f64; N] {
    std::array::from_fn(|i| field(vm, value, i))
}

fn set_fields(vm: &mut Vm, value: &Value, new: &[f64]) {
    if let Value::Object(o) = value {
        for (slot, n) in vm.get_mut(*o).slots.iter_mut().zip(new) {
            *slot = Value::Number(*n);
        }
    }
}

pub fn make(vm: &mut Vm, class: &str, values: &[f64]) -> Value {
    let object = Value::Object(vm.alloc(vm.native_class(class)));
    set_fields(vm, &object, values);
    object
}

fn init<const N: usize>(vm: &mut Vm, this: &Value, args: &[Value], defaults: [f64; N]) -> Res<Value> {
    let mut values = defaults;
    for (index, value) in values.iter_mut().enumerate() {
        *value = number_arg(vm, args, index, *value)?;
    }
    set_fields(vm, this, &values);
    Ok(Value::Undefined)
}

fn describe(vm: &Vm, this: &Value, names: &[&str]) -> Value {
    let parts: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{name}={}", number_to_string(field(vm, this, i))))
        .collect();
    Value::from(format!("({})", parts.join(", ")))
}

pub fn read_matrix(vm: &Vm, value: &Value) -> Matrix {
    let [a, b, c, d, tx, ty] = fields(vm, value).map(|n| n as f32);
    Matrix { a, b, c, d, tx: tx * 20.0, ty: ty * 20.0 }
}

pub fn write_matrix(vm: &mut Vm, m: Matrix) -> Value {
    let values = [m.a, m.b, m.c, m.d, m.tx / 20.0, m.ty / 20.0].map(|n| n as f64);
    make(vm, "Matrix", &values)
}

/// The result of applying `inner` first and `outer` second.
pub fn concat(outer: Matrix, inner: Matrix) -> Matrix {
    let (o, i) = (outer, inner);
    Matrix {
        a: o.a * i.a + o.c * i.b,
        b: o.b * i.a + o.d * i.b,
        c: o.a * i.c + o.c * i.d,
        d: o.b * i.c + o.d * i.d,
        tx: o.a * i.tx + o.c * i.ty + o.tx,
        ty: o.b * i.tx + o.d * i.ty + o.ty,
    }
}

pub fn invert(m: Matrix) -> Matrix {
    let det = m.a * m.d - m.b * m.c;
    if det == 0.0 {
        return Matrix { a: 0.0, b: 0.0, c: 0.0, d: 0.0, tx: -m.tx, ty: -m.ty };
    }
    Matrix {
        a: m.d / det,
        b: -m.b / det,
        c: -m.c / det,
        d: m.a / det,
        tx: (m.c * m.ty - m.d * m.tx) / det,
        ty: (m.b * m.tx - m.a * m.ty) / det,
    }
}

pub fn apply(m: Matrix, x: f32, y: f32) -> (f32, f32) {
    (m.a * x + m.c * y + m.tx, m.b * x + m.d * y + m.ty)
}

/// Bounds of a rectangle after a transformation.
pub fn apply_bounds(m: Matrix, b: [f32; 4]) -> [f32; 4] {
    let corners = [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])];
    let [first, rest @ ..] = corners.map(|(x, y)| apply(m, x, y));
    rest.iter().fold([first.0, first.1, first.0, first.1], |all, p| {
        crate::shapes::merge(all, [p.0, p.1, p.0, p.1])
    })
}

pub fn read_color(vm: &Vm, value: &Value) -> ColorTransform {
    let f: [f64; 8] = fields(vm, value);
    ColorTransform {
        multiply: std::array::from_fn(|i| f[i] as f32),
        add: std::array::from_fn(|i| f[i + 4] as f32 / 255.0),
    }
}

pub fn write_color(vm: &mut Vm, color: ColorTransform) -> Value {
    let mut values = [0.0; 8];
    for i in 0..4 {
        values[i] = color.multiply[i] as f64;
        values[i + 4] = (color.add[i] * 255.0).round() as f64;
    }
    make(vm, "ColorTransform", &values)
}

/// Combines the matrix in `this` with a change applied after it.
fn after(vm: &mut Vm, this: &Value, change: [f64; 6]) -> Res<Value> {
    let [a, b, c, d, tx, ty] = fields(vm, this);
    let [e, f, g, h, i, j] = change;
    let result = [
        a * e + b * g,
        a * f + b * h,
        c * e + d * g,
        c * f + d * h,
        tx * e + ty * g + i,
        tx * f + ty * h + j,
    ];
    set_fields(vm, this, &result);
    Ok(Value::Undefined)
}

fn transform_point(vm: &mut Vm, this: &Value, args: &[Value], moved: bool) -> Res<Value> {
    let [a, b, c, d, tx, ty] = fields(vm, this);
    let [x, y] = fields(vm, &arg(args, 0));
    let (tx, ty) = if moved { (tx, ty) } else { (0.0, 0.0) };
    Ok(make(vm, "Point", &[a * x + c * y + tx, b * x + d * y + ty]))
}

fn intersect(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
    let (right, bottom) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (right > x && bottom > y).then_some([x, y, right - x, bottom - y])
}

pub fn register(vm: &mut Vm) {
    let clone: NativeFn = |vm, this, _| {
        let Value::Object(o) = this else { return Ok(Value::Null) };
        let (class, values) = (vm.get(*o).vt.class, vm.get(*o).slots.clone());
        let copy = vm.alloc(class);
        vm.get_mut(copy).slots = values;
        Ok(Value::Object(copy))
    };
    let equals: NativeFn = |vm, this, args| {
        let count = this.object().map_or(0, |o| vm.get(o).slots.len());
        let other = arg(args, 0);
        let same = !other.is_nothing()
            && (0..count).all(|i| field(vm, this, i) == field(vm, &other, i));
        Ok(same.into())
    };
    let zero = || Value::Number(0.0);

    vm.define("flash.geom", "Point", "Object")
        .slot("x", zero(), Kind::Number)
        .slot("y", zero(), Kind::Number)
        .init(|vm, this, args| init(vm, this, args, [0.0; 2]))
        .getter("length", |vm, this, _| {
            let [x, y] = fields(vm, this);
            Ok(x.hypot(y).into())
        })
        .method("clone", clone)
        .method("equals", equals)
        .method("add", |vm, this, args| {
            let ([a, b], [c, d]) = (fields(vm, this), fields(vm, &arg(args, 0)));
            Ok(make(vm, "Point", &[a + c, b + d]))
        })
        .method("subtract", |vm, this, args| {
            let ([a, b], [c, d]) = (fields(vm, this), fields(vm, &arg(args, 0)));
            Ok(make(vm, "Point", &[a - c, b - d]))
        })
        .method("offset", |vm, this, args| {
            let [x, y] = fields(vm, this);
            let moved = [x + number_arg(vm, args, 0, 0.0)?, y + number_arg(vm, args, 1, 0.0)?];
            set_fields(vm, this, &moved);
            Ok(Value::Undefined)
        })
        .method("normalize", |vm, this, args| {
            let [x, y] = fields(vm, this);
            let length = x.hypot(y);
            if length > 0.0 {
                let scale = number_arg(vm, args, 0, 1.0)? / length;
                set_fields(vm, this, &[x * scale, y * scale]);
            }
            Ok(Value::Undefined)
        })
        .method("setTo", |vm, this, args| init(vm, this, args, [0.0; 2]))
        .method("copyFrom", |vm, this, args| {
            let values: [f64; 2] = fields(vm, &arg(args, 0));
            set_fields(vm, this, &values);
            Ok(Value::Undefined)
        })
        .method("toString", |vm, this, _| Ok(describe(vm, this, &["x", "y"])))
        .static_method("distance", |vm, _, args| {
            let ([a, b], [c, d]) = (fields(vm, &arg(args, 0)), fields(vm, &arg(args, 1)));
            Ok((a - c).hypot(b - d).into())
        })
        .static_method("interpolate", |vm, _, args| {
            let ([a, b], [c, d]) = (fields(vm, &arg(args, 0)), fields(vm, &arg(args, 1)));
            let f = number_arg(vm, args, 2, 0.0)?;
            Ok(make(vm, "Point", &[c + (a - c) * f, d + (b - d) * f]))
        })
        .static_method("polar", |vm, _, args| {
            let (length, angle) = (number_arg(vm, args, 0, 0.0)?, number_arg(vm, args, 1, 0.0)?);
            Ok(make(vm, "Point", &[length * angle.cos(), length * angle.sin()]))
        })
        .build();

    vm.define("flash.geom", "Rectangle", "Object")
        .slot("x", zero(), Kind::Number)
        .slot("y", zero(), Kind::Number)
        .slot("width", zero(), Kind::Number)
        .slot("height", zero(), Kind::Number)
        .init(|vm, this, args| init(vm, this, args, [0.0; 4]))
        .accessor("left", |vm, t, _| Ok(field(vm, t, 0).into()), |vm, t, a| {
            let ([x, y, w, h], n) = (fields(vm, t), number_arg(vm, a, 0, 0.0)?);
            set_fields(vm, t, &[n, y, w + x - n, h]);
            Ok(Value::Undefined)
        })
        .accessor("top", |vm, t, _| Ok(field(vm, t, 1).into()), |vm, t, a| {
            let ([x, y, w, h], n) = (fields(vm, t), number_arg(vm, a, 0, 0.0)?);
            set_fields(vm, t, &[x, n, w, h + y - n]);
            Ok(Value::Undefined)
        })
        .accessor(
            "right",
            |vm, t, _| Ok((field(vm, t, 0) + field(vm, t, 2)).into()),
            |vm, t, a| {
                let ([x, y, _, h], n) = (fields(vm, t), number_arg(vm, a, 0, 0.0)?);
                set_fields(vm, t, &[x, y, n - x, h]);
                Ok(Value::Undefined)
            },
        )
        .accessor(
            "bottom",
            |vm, t, _| Ok((field(vm, t, 1) + field(vm, t, 3)).into()),
            |vm, t, a| {
                let ([x, y, w, _], n) = (fields(vm, t), number_arg(vm, a, 0, 0.0)?);
                set_fields(vm, t, &[x, y, w, n - y]);
                Ok(Value::Undefined)
            },
        )
        .getter("topLeft", |vm, t, _| {
            let [x, y] = fields(vm, t);
            Ok(make(vm, "Point", &[x, y]))
        })
        .getter("bottomRight", |vm, t, _| {
            let [x, y, w, h] = fields(vm, t);
            Ok(make(vm, "Point", &[x + w, y + h]))
        })
        .getter("size", |vm, t, _| {
            let [_, _, w, h] = fields(vm, t);
            Ok(make(vm, "Point", &[w, h]))
        })
        .method("clone", clone)
        .method("equals", equals)
        .method("isEmpty", |vm, t, _| {
            let [_, _, w, h] = fields(vm, t);
            Ok((w <= 0.0 || h <= 0.0).into())
        })
        .method("setEmpty", |vm, t, _| {
            set_fields(vm, t, &[0.0; 4]);
            Ok(Value::Undefined)
        })
        .method("setTo", |vm, t, a| init(vm, t, a, [0.0; 4]))
        .method("copyFrom", |vm, t, a| {
            let values: [f64; 4] = fields(vm, &arg(a, 0));
            set_fields(vm, t, &values);
            Ok(Value::Undefined)
        })
        .method("contains", |vm, t, a| {
            let [x, y, w, h] = fields(vm, t);
            let (px, py) = (number_arg(vm, a, 0, 0.0)?, number_arg(vm, a, 1, 0.0)?);
            Ok((px >= x && px < x + w && py >= y && py < y + h).into())
        })
        .method("containsPoint", |vm, t, a| {
            let ([x, y, w, h], [px, py]) = (fields(vm, t), fields(vm, &arg(a, 0)));
            Ok((px >= x && px < x + w && py >= y && py < y + h).into())
        })
        .method("containsRect", |vm, t, a| {
            let ([x, y, w, h], [x2, y2, w2, h2]) = (fields(vm, t), fields(vm, &arg(a, 0)));
            Ok((x2 >= x && y2 >= y && x2 + w2 <= x + w && y2 + h2 <= y + h).into())
        })
        .method("offset", |vm, t, a| {
            let [x, y] = fields(vm, t);
            let moved = [x + number_arg(vm, a, 0, 0.0)?, y + number_arg(vm, a, 1, 0.0)?];
            set_fields(vm, t, &moved);
            Ok(Value::Undefined)
        })
        .method("inflate", |vm, t, a| {
            let [x, y, w, h] = fields(vm, t);
            let (dx, dy) = (number_arg(vm, a, 0, 0.0)?, number_arg(vm, a, 1, 0.0)?);
            set_fields(vm, t, &[x - dx, y - dy, w + 2.0 * dx, h + 2.0 * dy]);
            Ok(Value::Undefined)
        })
        .method("intersects", |vm, t, a| {
            Ok(intersect(fields(vm, t), fields(vm, &arg(a, 0))).is_some().into())
        })
        .method("intersection", |vm, t, a| {
            let both = intersect(fields(vm, t), fields(vm, &arg(a, 0)));
            Ok(make(vm, "Rectangle", &both.unwrap_or_default()))
        })
        .method("union", |vm, t, a| {
            let (a, b): ([f64; 4], [f64; 4]) = (fields(vm, t), fields(vm, &arg(a, 0)));
            let empty = |r: [f64; 4]| r[2] <= 0.0 || r[3] <= 0.0;
            let result = if empty(a) {
                b
            } else if empty(b) {
                a
            } else {
                let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
                let right = (a[0] + a[2]).max(b[0] + b[2]);
                [x, y, right - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
            };
            Ok(make(vm, "Rectangle", &result))
        })
        .method("toString", |vm, t, _| Ok(describe(vm, t, &["x", "y", "w", "h"])))
        .build();

    vm.define("flash.geom", "Matrix", "Object")
        .slot("a", Value::Number(1.0), Kind::Number)
        .slot("b", zero(), Kind::Number)
        .slot("c", zero(), Kind::Number)
        .slot("d", Value::Number(1.0), Kind::Number)
        .slot("tx", zero(), Kind::Number)
        .slot("ty", zero(), Kind::Number)
        .init(|vm, t, a| init(vm, t, a, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]))
        .method("clone", clone)
        .method("setTo", |vm, t, a| init(vm, t, a, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]))
        .method("copyFrom", |vm, t, a| {
            let values: [f64; 6] = fields(vm, &arg(a, 0));
            set_fields(vm, t, &values);
            Ok(Value::Undefined)
        })
        .method("identity", |vm, t, _| {
            set_fields(vm, t, &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
            Ok(Value::Undefined)
        })
        .method("concat", |vm, t, a| {
            let change = fields(vm, &arg(a, 0));
            after(vm, t, change)
        })
        .method("translate", |vm, t, a| {
            let (x, y) = (number_arg(vm, a, 0, 0.0)?, number_arg(vm, a, 1, 0.0)?);
            after(vm, t, [1.0, 0.0, 0.0, 1.0, x, y])
        })
        .method("scale", |vm, t, a| {
            let (x, y) = (number_arg(vm, a, 0, 1.0)?, number_arg(vm, a, 1, 1.0)?);
            after(vm, t, [x, 0.0, 0.0, y, 0.0, 0.0])
        })
        .method("rotate", |vm, t, a| {
            let (sin, cos) = number_arg(vm, a, 0, 0.0)?.sin_cos();
            after(vm, t, [cos, sin, -sin, cos, 0.0, 0.0])
        })
        .method("invert", |vm, t, _| {
            let [a, b, c, d, tx, ty] = fields(vm, t);
            let det = a * d - b * c;
            let result = if det == 0.0 {
                [0.0, 0.0, 0.0, 0.0, -tx, -ty]
            } else {
                [
                    d / det,
                    -b / det,
                    -c / det,
                    a / det,
                    (c * ty - d * tx) / det,
                    (b * tx - a * ty) / det,
                ]
            };
            set_fields(vm, t, &result);
            Ok(Value::Undefined)
        })
        .method("createBox", |vm, t, a| {
            let (sx, sy) = (number_arg(vm, a, 0, 1.0)?, number_arg(vm, a, 1, 1.0)?);
            let (sin, cos) = number_arg(vm, a, 2, 0.0)?.sin_cos();
            let (x, y) = (number_arg(vm, a, 3, 0.0)?, number_arg(vm, a, 4, 0.0)?);
            set_fields(vm, t, &[cos * sx, sin * sy, -sin * sx, cos * sy, x, y]);
            Ok(Value::Undefined)
        })
        .method("createGradientBox", |vm, t, a| {
            let (w, h) = (number_arg(vm, a, 0, 0.0)?, number_arg(vm, a, 1, 0.0)?);
            let (sin, cos) = number_arg(vm, a, 2, 0.0)?.sin_cos();
            let (x, y) = (number_arg(vm, a, 3, 0.0)?, number_arg(vm, a, 4, 0.0)?);
            let (sx, sy) = (w / 1638.4, h / 1638.4);
            let values = [cos * sx, sin * sy, -sin * sx, cos * sy, x + w / 2.0, y + h / 2.0];
            set_fields(vm, t, &values);
            Ok(Value::Undefined)
        })
        .method("transformPoint", |vm, t, a| transform_point(vm, t, a, true))
        .method("deltaTransformPoint", |vm, t, a| transform_point(vm, t, a, false))
        .method("toString", |vm, t, _| Ok(describe(vm, t, &["a", "b", "c", "d", "tx", "ty"])))
        .build();

    vm.define("flash.geom", "ColorTransform", "Object")
        .slot("redMultiplier", Value::Number(1.0), Kind::Number)
        .slot("greenMultiplier", Value::Number(1.0), Kind::Number)
        .slot("blueMultiplier", Value::Number(1.0), Kind::Number)
        .slot("alphaMultiplier", Value::Number(1.0), Kind::Number)
        .slot("redOffset", zero(), Kind::Number)
        .slot("greenOffset", zero(), Kind::Number)
        .slot("blueOffset", zero(), Kind::Number)
        .slot("alphaOffset", zero(), Kind::Number)
        .init(|vm, t, a| init(vm, t, a, [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]))
        .accessor(
            "color",
            |vm, t, _| {
                let part = |slot| field(vm, t, slot) as i32 & 0xFF;
                Ok(((part(4) << 16 | part(5) << 8 | part(6)) as u32).into())
            },
            |vm, t, a| {
                let color = vm.to_i32(&arg(a, 0))? as u32;
                let [r, g, b] = [color >> 16, color >> 8, color].map(|c| (c & 0xFF) as f64);
                let (alpha, offset) = (field(vm, t, 3), field(vm, t, 7));
                set_fields(vm, t, &[0.0, 0.0, 0.0, alpha, r, g, b, offset]);
                Ok(Value::Undefined)
            },
        )
        .method("concat", |vm, t, a| {
            let (outer, inner): ([f64; 8], [f64; 8]) = (fields(vm, t), fields(vm, &arg(a, 0)));
            let values: [f64; 8] = std::array::from_fn(|i| {
                if i < 4 { outer[i] * inner[i] } else { outer[i] + outer[i - 4] * inner[i] }
            });
            set_fields(vm, t, &values);
            Ok(Value::Undefined)
        })
        .method("toString", |vm, t, _| {
            let names = [
                "redMultiplier",
                "greenMultiplier",
                "blueMultiplier",
                "alphaMultiplier",
                "redOffset",
                "greenOffset",
                "blueOffset",
                "alphaOffset",
            ];
            Ok(describe(vm, t, &names))
        })
        .build();
}
