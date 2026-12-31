//! flash.display classes.

use rp_avm2::builtins::{arg, int_arg, number_arg, object_to_string, text_arg};
use rp_avm2::{Kind as Type, Native, NativeFn, Res, Str, Value, Vm};

use crate::geom::{self, concat, invert, make, read_color, read_matrix, write_color, write_matrix};
use crate::stage::{self, Frames, Id, Node, Pose, Scene, host, node_of, set_playing};

/// Pixels to whole twips.
fn to_twips(n: f64) -> f32 {
    if n.is_finite() { (n * 20.0) as i32 as f32 } else { 0.0 }
}

pub fn this_id(vm: &mut Vm, this: &Value) -> Res<Id> {
    match node_of(vm, this) {
        Some(id) => Ok(id),
        None => Err(vm.type_error(2007, "Parameter must be non-null.")),
    }
}

/// The display object given as an argument.
fn child_arg(vm: &mut Vm, args: &[Value], name: &str) -> Res<Id> {
    match node_of(vm, &arg(args, 0)) {
        Some(id) => Ok(id),
        None => Err(vm.type_error(2007, &format!("Parameter {name} must be non-null."))),
    }
}

fn object_of(vm: &mut Vm, id: Option<Id>) -> Value {
    id.and_then(|id| host(vm).node(id).object).map_or(Value::Null, Value::Object)
}

/// Rotation and scale of an object, worked out from its matrix if needed.
fn pose(node: &mut Node) -> Pose {
    let m = node.matrix;
    *node.pose.get_or_insert_with(|| {
        let [a, b, c, d] = [m.a, m.b, m.c, m.d].map(|n| n as f64);
        let (x, y) = (b.atan2(a), (-c).atan2(d));
        Pose { rotation: x.to_degrees(), skew: y - x, scale_x: a.hypot(b), scale_y: c.hypot(d) }
    })
}

fn change_pose(vm: &mut Vm, this: &Value, change: impl FnOnce(&mut Pose)) -> Res<Value> {
    let id = this_id(vm, this)?;
    let node = host(vm).node_mut(id);
    let mut new = pose(node);
    change(&mut new);
    let turn = new.rotation.to_radians();
    let other = turn + new.skew;
    node.matrix.a = (new.scale_x * turn.cos()) as f32;
    node.matrix.b = (new.scale_x * turn.sin()) as f32;
    node.matrix.c = (-new.scale_y * other.sin()) as f32;
    node.matrix.d = (new.scale_y * other.cos()) as f32;
    node.pose = Some(new);
    node.scripted = true;
    Ok(Value::Undefined)
}

/// Setting a width or height scales the object, following the odd way Flash
/// treats rotated ones.
fn set_size(vm: &mut Vm, this: &Value, args: &[Value], wide: bool) -> Res<Value> {
    let value = number_arg(vm, args, 0, 0.0)?;
    if !value.is_finite() || value < 0.0 {
        return Ok(Value::Undefined);
    }
    let id = this_id(vm, this)?;
    let player = host(vm);
    if player.node(id).text.is_some() {
        // Text fields change their box and leave the letters alone.
        let old = pose(player.node_mut(id));
        let scale = if wide { old.scale_x } else { old.scale_y }.abs();
        if let Some(text) = &mut player.node_mut(id).text {
            text.area[if wide { 2 } else { 3 }] = (value / scale.max(1e-6)).min(1e6) as f32;
            text.changed();
        }
        return Ok(Value::Undefined);
    }
    let Some(b) = player.bounds(id, Default::default()) else { return Ok(Value::Undefined) };
    let (width, height) = ((b[2] - b[0]) as f64 / 20.0, (b[3] - b[1]) as f64 / 20.0);
    let aspect = height / width;
    let old = pose(player.node_mut(id));
    let (sin, cos) = old.rotation.to_radians().sin_cos();
    let (sin, cos) = (sin.abs(), cos.abs());
    let (tx, ty) = (value / width, value / height);
    let both = (cos + aspect * sin) * (aspect * cos + sin);
    let (x, y) = if wide {
        (
            aspect * (cos * tx + sin * ty) / both,
            (sin * old.scale_x + aspect * cos * old.scale_y) / (aspect * cos + sin),
        )
    } else {
        (
            (aspect * cos * old.scale_x + sin * old.scale_y) / (aspect * cos + sin),
            aspect * (sin * tx + cos * ty) / both,
        )
    };
    let finite = |n: f64| if n.is_finite() { n } else { 0.0 };
    change_pose(vm, this, |p| {
        p.scale_x = finite(x);
        p.scale_y = finite(y);
    })
}

fn size(vm: &mut Vm, this: &Value, wide: bool) -> Res<Value> {
    let id = this_id(vm, this)?;
    let matrix = host(vm).node(id).local();
    let bounds = host(vm).bounds(id, matrix);
    let size = bounds.map_or(0.0, |b| if wide { b[2] - b[0] } else { b[3] - b[1] });
    Ok((size.round() as f64 / 20.0).into())
}

fn set_position(vm: &mut Vm, this: &Value, args: &[Value], wide: bool) -> Res<Value> {
    let value = to_twips(number_arg(vm, args, 0, 0.0)?);
    let id = this_id(vm, this)?;
    let node = host(vm).node_mut(id);
    if wide { node.matrix.tx = value } else { node.matrix.ty = value }
    node.scripted = true;
    Ok(Value::Undefined)
}

fn get_mouse(vm: &mut Vm, this: &Value) -> Res<(f64, f64)> {
    let id = this_id(vm, this)?;
    let player = host(vm);
    let (x, y) = (player.mouse.x as f32 * 20.0, player.mouse.y as f32 * 20.0);
    let (x, y) = geom::apply(invert(player.world(id)), x, y);
    Ok((x.round() as f64 / 20.0, y.round() as f64 / 20.0))
}

/// Bounds of an object in the space of another one, or of itself.
fn get_bounds(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let target = node_of(vm, &arg(args, 0)).unwrap_or(id);
    let player = host(vm);
    let matrix =
        if target == id { Default::default() } else { concat(invert(player.world(target)), player.world(id)) };
    let b = player.bounds(id, matrix).unwrap_or_default();
    let values = [b[0], b[1], b[2] - b[0], b[3] - b[1]].map(|n| n.round() as f64 / 20.0);
    Ok(make(vm, "Rectangle", &values))
}

fn convert_point(vm: &mut Vm, this: &Value, args: &[Value], to_stage: bool) -> Res<Value> {
    let id = this_id(vm, this)?;
    let [x, y] = geom::fields(vm, &arg(args, 0)).map(|n| (n * 20.0) as f32);
    let world = host(vm).world(id);
    let (x, y) = geom::apply(if to_stage { world } else { invert(world) }, x, y);
    Ok(make(vm, "Point", &[x.round() as f64 / 20.0, y.round() as f64 / 20.0]))
}

fn hit_test_point(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let x = (number_arg(vm, args, 0, 0.0)? * 20.0) as f32;
    let y = (number_arg(vm, args, 1, 0.0)? * 20.0) as f32;
    let player = host(vm);
    if arg(args, 2).to_bool() {
        return Ok(player.covers_tree(id, x, y).into());
    }
    let inside = player
        .bounds(id, player.world(id))
        .is_some_and(|b| x >= b[0] && x < b[2] && y >= b[1] && y < b[3]);
    Ok(inside.into())
}

fn hit_test_object(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let other = child_arg(vm, args, "obj")?;
    let player = host(vm);
    let bounds = |id| player.bounds(id, player.world(id));
    let hit = match (bounds(id), bounds(other)) {
        (Some(a), Some(b)) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3],
        _ => false,
    };
    Ok(hit.into())
}

fn set_mask(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let mask = node_of(vm, &arg(args, 0));
    let player = host(vm);
    if let Some(old) = player.node_mut(id).mask.take()
        && player.has(old)
    {
        player.node_mut(old).masks = None;
    }
    if let Some(mask) = mask {
        if let Some(other) = player.node_mut(mask).masks.take()
            && player.has(other)
        {
            player.node_mut(other).mask = None;
        }
        player.node_mut(mask).masks = Some(id);
        player.node_mut(id).mask = Some(mask);
    }
    Ok(Value::Undefined)
}

fn get_root(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let player = host(vm);
    let is_root = |c: &Id| Some(*c) == player.root || player.node(*c).info.is_some();
    // Objects put directly on the stage have the stage as their root.
    let found = player.ancestors(id).find(is_root);
    let found = found.or(player.on_stage(id).then_some(player.stage));
    Ok(object_of(vm, found))
}

fn loader_info(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let player = host(vm);
    if let Some(info) = player.ancestors(id).find_map(|c| player.node(c).info) {
        return Ok(Value::Object(info));
    }
    if !player.on_stage(id) && !player.ancestors(id).any(|c| Some(c) == player.root) {
        return Ok(Value::Null);
    }
    Ok(host(vm).kept.get("loaderInfo").cloned().unwrap_or(Value::Null))
}

/// Defines getter and setter for a yes or no property of a display object.
macro_rules! flag {
    ($field:ident) => {
        (
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok(host(vm).node(id).$field.into())
            },
            |vm, this, args| {
                let id = this_id(vm, this)?;
                host(vm).node_mut(id).$field = arg(args, 0).to_bool();
                Ok(Value::Undefined)
            },
        )
    };
}

/// Same for one part of the rotation and scale.
macro_rules! pose {
    ($field:ident) => {
        (
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok(pose(host(vm).node_mut(id)).$field.into())
            },
            |vm, this, args| {
                let value = number_arg(vm, args, 0, 0.0)?;
                let value = if value.is_nan() { 0.0 } else { value };
                change_pose(vm, this, |p| p.$field = value)
            },
        )
    };
}

type Accessor = (NativeFn, NativeFn);

pub fn display_init(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let mut class = vm.class_of(this);
    // Only classes meant for it can be created or extended by scripts.
    while let Some(id) = class {
        let info = vm.class(id);
        if info.package.starts_with("flash.") {
            let abstracts =
                ["DisplayObject", "InteractiveObject", "DisplayObjectContainer", "Graphics"];
            if abstracts.contains(&&*info.name) {
                let message = format!("{}$ class cannot be instantiated.", info.name);
                return Err(vm.error("ArgumentError", 2012, &message));
            }
            break;
        }
        class = info.base;
    }
    let id = this_id(vm, this)?;
    stage::construct_children(vm, id)?;
    Ok(Value::Undefined)
}

fn get_filters(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let mut list = Vec::new();
    for filter in host(vm).node(id).filters.clone() {
        list.extend(crate::filters::write(vm, &filter)?);
    }
    Ok(vm.new_array(list))
}

fn set_filters(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let mut filters = Vec::new();
    for item in rp_avm2::builtins::array::items(vm, &arg(args, 0)).unwrap_or_default() {
        filters.extend(crate::filters::read(vm, &item)?);
    }
    host(vm).node_mut(id).filters = filters;
    Ok(Value::Undefined)
}

fn get_scroll(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let Some(rect) = host(vm).node(id).scroll else { return Ok(Value::Null) };
    Ok(make(vm, "Rectangle", &rect.map(|n| n as f64 / 20.0)))
}

fn set_scroll(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let rect = match arg(args, 0) {
        Value::Object(o) => Some(geom::fields(vm, &Value::Object(o)).map(to_twips)),
        _ => None,
    };
    host(vm).node_mut(id).scroll = rect;
    Ok(Value::Undefined)
}

/// Getter and setter for one look of a button.
macro_rules! look {
    ($index:literal) => {
        (
            |vm, this, _| {
                let id = this_id(vm, this)?;
                let look = host(vm).node(id).button.as_ref().and_then(|b| b.looks[$index]);
                if let Some(look) = look {
                    stage::construct_tree(vm, look)?;
                }
                Ok(object_of(vm, look))
            },
            |vm, this, args| set_look(vm, this, args, $index),
        )
    };
}

fn set_look(vm: &mut Vm, this: &Value, args: &[Value], index: usize) -> Res<Value> {
    let id = this_id(vm, this)?;
    let look = node_of(vm, &arg(args, 0));
    if let Some(look) = look {
        check_add(vm, id, look)?;
        if host(vm).node(look).parent.is_some() {
            stage::remove_child(vm, look)?;
        }
        host(vm).node_mut(look).parent = Some(id);
    }
    let player = host(vm);
    let Some(button) = &mut player.node_mut(id).button else { return Ok(Value::Undefined) };
    let old = std::mem::replace(&mut button.looks[index], look);
    let (now, still_used) = (button.now, button.looks.contains(&old));
    if let Some(old) = old
        && !still_used
        && player.has(old)
    {
        player.node_mut(old).parent = None;
    }
    stage::show_look(player, id, now);
    Ok(Value::Undefined)
}

fn register_button(vm: &mut Vm) {
    let looks: [Accessor; 4] = [look!(0), look!(1), look!(2), look!(3)];
    vm.define("flash.display", "SimpleButton", "InteractiveObject")
        .init(|vm, this, args| {
            display_init(vm, this, &[])?;
            for (index, look) in args.iter().enumerate().take(4) {
                if !look.is_nothing() {
                    set_look(vm, this, std::slice::from_ref(look), index)?;
                }
            }
            Ok(Value::Undefined)
        })
        .slot("enabled", Value::Bool(true), Type::Bool)
        .slot("useHandCursor", Value::Bool(true), Type::Bool)
        .slot("trackAsMenu", Value::Bool(false), Type::Bool)
        .slot("soundTransform", Value::Null, Type::Any)
        .accessor("upState", looks[0].0, looks[0].1)
        .accessor("overState", looks[1].0, looks[1].1)
        .accessor("downState", looks[2].0, looks[2].1)
        .accessor("hitTestState", looks[3].0, looks[3].1)
        .build();
}

pub fn register(vm: &mut Vm) {
    vm.define("flash.display", "IBitmapDrawable", "Object").interface().build();
    let visible: Accessor = flag!(visible);
    let (scale_x, scale_y): (Accessor, Accessor) = (pose!(scale_x), pose!(scale_y));
    vm.define("flash.display", "DisplayObject", "EventDispatcher")
        .init(display_init)
        .accessor("filters", get_filters, set_filters)
        .accessor(
            "blendMode",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok(Value::str(host(vm).node(id).blend))
            },
            |vm, this, args| {
                let id = this_id(vm, this)?;
                let name = text_arg(vm, args, 0)?;
                let names = ["shader"].into_iter().chain((1..=14).map(crate::filters::blend_name));
                let Some(known) = names.into_iter().find(|n| **n == *name) else {
                    let message = "Parameter blendMode must be one of the accepted values.";
                    return Err(vm.error("ArgumentError", 2008, message));
                };
                host(vm).node_mut(id).blend = known;
                Ok(Value::Undefined)
            },
        )
        .accessor("scrollRect", get_scroll, set_scroll)
        .slot("cacheAsBitmap", Value::Bool(false), Type::Bool)
        .slot("opaqueBackground", Value::Null, Type::Any)
        .accessor(
            "scale9Grid",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                let Some([l, t, r, b]) = host(vm).node(id).grid else { return Ok(Value::Null) };
                let rect = [l, t, r - l, b - t].map(|n| n as f64 / 20.0);
                Ok(make(vm, "Rectangle", &rect))
            },
            |vm, this, args| {
                let id = this_id(vm, this)?;
                let rect = match arg(args, 0) {
                    Value::Object(o) => {
                        let [x, y, w, h] = geom::fields(vm, &Value::Object(o)).map(to_twips);
                        Some([x, y, x + w, y + h])
                    }
                    _ => None,
                };
                host(vm).node_mut(id).grid = rect;
                Ok(Value::Undefined)
            },
        )
        .slot("accessibilityProperties", Value::Null, Type::Any)
        .slot("rotationX", Value::Number(0.0), Type::Number)
        .slot("rotationY", Value::Number(0.0), Type::Number)
        .slot("rotationZ", Value::Number(0.0), Type::Number)
        .slot("metaData", Value::Null, Type::Any)
        .slot("z", Value::Number(0.0), Type::Number)
        .slot("scaleZ", Value::Number(1.0), Type::Number)
        .accessor(
            "x",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok((host(vm).node(id).matrix.tx as f64 / 20.0).into())
            },
            |vm, this, args| set_position(vm, this, args, true),
        )
        .accessor(
            "y",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok((host(vm).node(id).matrix.ty as f64 / 20.0).into())
            },
            |vm, this, args| set_position(vm, this, args, false),
        )
        .accessor("scaleX", scale_x.0, scale_x.1)
        .accessor("scaleY", scale_y.0, scale_y.1)
        .accessor(
            "rotation",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok(pose(host(vm).node_mut(id)).rotation.into())
            },
            |vm, this, args| {
                let value = number_arg(vm, args, 0, 0.0)?;
                let value = if value.is_finite() { value % 360.0 } else { 0.0 };
                let value = if value > 180.0 {
                    value - 360.0
                } else if value < -180.0 {
                    value + 360.0
                } else {
                    value
                };
                change_pose(vm, this, |p| p.rotation = value)
            },
        )
        .accessor("width", |vm, t, _| size(vm, t, true), |vm, t, a| set_size(vm, t, a, true))
        .accessor("height", |vm, t, _| size(vm, t, false), |vm, t, a| set_size(vm, t, a, false))
        .accessor("visible", visible.0, visible.1)
        .accessor(
            "alpha",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok((host(vm).node(id).color.multiply[3] as f64).into())
            },
            |vm, this, args| {
                let value = number_arg(vm, args, 0, 0.0)?;
                let id = this_id(vm, this)?;
                let node = host(vm).node_mut(id);
                // Stored in steps of 1/256.
                node.color.multiply[3] = (value * 256.0) as i16 as f32 / 256.0;
                node.scripted = true;
                Ok(Value::Undefined)
            },
        )
        .accessor(
            "name",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                Ok(host(vm).node(id).name.clone().map_or(Value::Null, Value::Str))
            },
            |vm, this, args| {
                let id = this_id(vm, this)?;
                if host(vm).node(id).depth > 0 {
                    let message = "The name property of a Timeline-placed object cannot be modified.";
                    return Err(vm.error("IllegalOperationError", 2078, message));
                }
                if arg(args, 0).is_nothing() {
                    return Err(vm.type_error(2007, "Parameter name must be non-null."));
                }
                let name = text_arg(vm, args, 0)?;
                host(vm).node_mut(id).name = Some(name);
                Ok(Value::Undefined)
            },
        )
        .getter("parent", |vm, this, _| {
            let id = this_id(vm, this)?;
            let parent = host(vm).node(id).parent;
            Ok(object_of(vm, parent))
        })
        .getter("stage", |vm, this, _| {
            let id = this_id(vm, this)?;
            let stage = host(vm).on_stage(id).then_some(host(vm).stage);
            Ok(object_of(vm, stage))
        })
        .getter("root", get_root)
        .getter("loaderInfo", loader_info)
        .getter("mouseX", |vm, this, _| Ok(get_mouse(vm, this)?.0.into()))
        .getter("mouseY", |vm, this, _| Ok(get_mouse(vm, this)?.1.into()))
        .accessor(
            "mask",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                let mask = host(vm).node(id).mask;
                Ok(object_of(vm, mask))
            },
            set_mask,
        )
        .accessor(
            "transform",
            |vm, this, _| {
                let transform = vm.alloc(vm.native_class("Transform"));
                vm.get_mut(transform).slots[0] = this.clone();
                Ok(Value::Object(transform))
            },
            |vm, this, args| {
                let from = vm.first_slot(&arg(args, 0));
                let (Some(from), to) = (node_of(vm, &from), this_id(vm, this)?) else {
                    return Err(vm.type_error(2007, "Parameter transform must be non-null."));
                };
                let (matrix, color) = (host(vm).node(from).matrix, host(vm).node(from).color);
                let node = host(vm).node_mut(to);
                (node.matrix, node.color, node.pose, node.scripted) = (matrix, color, None, true);
                Ok(Value::Undefined)
            },
        )
        .method("getBounds", get_bounds)
        .method("getRect", get_bounds)
        .method("localToGlobal", |vm, t, a| convert_point(vm, t, a, true))
        .method("globalToLocal", |vm, t, a| convert_point(vm, t, a, false))
        .method("hitTestPoint", hit_test_point)
        .method("hitTestObject", hit_test_object)
        .build();
    let drawable = vm.native_class("IBitmapDrawable");
    let object = vm.native_class("DisplayObject");
    vm.classes[object.0 as usize].interfaces.push(drawable);

    let mouse_enabled: Accessor = flag!(mouse_enabled);
    vm.define("flash.display", "InteractiveObject", "DisplayObject")
        .slot("doubleClickEnabled", Value::Bool(false), Type::Bool)
        .slot("tabEnabled", Value::Bool(false), Type::Bool)
        .slot("tabIndex", Value::Int(-1), Type::Int)
        .slot("focusRect", Value::Null, Type::Any)
        .slot("contextMenu", Value::Null, Type::Any)
        .slot("needsSoftKeyboard", Value::Bool(false), Type::Bool)
        .accessor("mouseEnabled", mouse_enabled.0, mouse_enabled.1)
        .build();
    register_container(vm);
    vm.define("flash.display", "Shape", "DisplayObject").getter("graphics", get_graphics).build();
    vm.define("flash.display", "MorphShape", "DisplayObject").build();
    vm.define("flash.display", "Sprite", "DisplayObjectContainer")
        .slot("buttonMode", Value::Bool(false), Type::Bool)
        .slot("useHandCursor", Value::Bool(true), Type::Bool)
        .accessor(
            "hitArea",
            |vm, this, _| {
                let id = this_id(vm, this)?;
                let area = host(vm).node(id).hit_area;
                Ok(object_of(vm, area))
            },
            |vm, this, args| {
                let id = this_id(vm, this)?;
                let area = node_of(vm, &arg(args, 0));
                host(vm).node_mut(id).hit_area = area;
                Ok(Value::Undefined)
            },
        )
        .slot("soundTransform", Value::Null, Type::Any)
        .getter("graphics", get_graphics)
        .getter("dropTarget", |_, _, _| Ok(Value::Null))
        .method("startDrag", start_drag)
        .method("stopDrag", |vm, _, _| {
            host(vm).kept.remove("drag");
            Ok(Value::Undefined)
        })
        .build();
    register_button(vm);
    register_clip(vm);
    register_stage(vm);

    vm.define("flash.geom", "Transform", "Object")
        .slot("\0owner", Value::Null, Type::Any)
        .init(|vm, this, args| {
            if let Value::Object(o) = this {
                vm.get_mut(*o).slots[0] = arg(args, 0);
            }
            Ok(Value::Undefined)
        })
        .accessor(
            "matrix",
            |vm, this, _| {
                let id = owner(vm, this)?;
                let matrix = host(vm).node(id).matrix;
                Ok(write_matrix(vm, matrix))
            },
            |vm, this, args| {
                let id = owner(vm, this)?;
                if arg(args, 0).is_nothing() {
                    return Ok(Value::Undefined);
                }
                let mut matrix = read_matrix(vm, &arg(args, 0));
                (matrix.tx, matrix.ty) = (matrix.tx.trunc(), matrix.ty.trunc());
                let node = host(vm).node_mut(id);
                (node.matrix, node.pose, node.scripted) = (matrix, None, true);
                Ok(Value::Undefined)
            },
        )
        .accessor(
            "colorTransform",
            |vm, this, _| {
                let id = owner(vm, this)?;
                let color = host(vm).node(id).color;
                Ok(write_color(vm, color))
            },
            |vm, this, args| {
                let id = owner(vm, this)?;
                if arg(args, 0).is_nothing() {
                    return Err(vm.type_error(2007, "Parameter colorTransform must be non-null."));
                }
                let color = read_color(vm, &arg(args, 0));
                let node = host(vm).node_mut(id);
                (node.color, node.scripted) = (color, true);
                Ok(Value::Undefined)
            },
        )
        .getter("concatenatedMatrix", |vm, this, _| {
            let id = owner(vm, this)?;
            let matrix = host(vm).world(id);
            Ok(write_matrix(vm, matrix))
        })
        .getter("concatenatedColorTransform", |vm, this, _| {
            let id = owner(vm, this)?;
            let player = host(vm);
            let start = rp_swf::ColorTransform::default();
            let color = player
                .ancestors(id)
                .fold(start, |inner, id| crate::scene::combine(player.node(id).color, inner));
            Ok(write_color(vm, color))
        })
        .getter("pixelBounds", |vm, this, _| {
            let target = vm.first_slot(this);
            let stage = object_of(vm, Some(0));
            get_bounds(vm, &target, &[stage])
        })
        .slot("matrix3D", Value::Null, Type::Any)
        .slot("perspectiveProjection", Value::Null, Type::Any)
        .build();
}

/// The display object a Transform belongs to.
fn owner(vm: &mut Vm, this: &Value) -> Res<Id> {
    let object = vm.first_slot(this);
    this_id(vm, &object)
}

trait FirstSlot {
    fn first_slot(&mut self, value: &Value) -> Value;
}

impl FirstSlot for Vm {
    fn first_slot(&mut self, value: &Value) -> Value {
        value.object().and_then(|o| self.get(o).slots.first().cloned()).unwrap_or_default()
    }
}

fn get_graphics(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    if let Some(existing) = host(vm).node(id).graphics_object {
        return Ok(Value::Object(existing));
    }
    let graphics = vm.alloc(vm.native_class("Graphics"));
    vm.get_mut(graphics).slots[0] = this.clone();
    host(vm).node_mut(id).graphics_object = Some(graphics);
    Ok(Value::Object(graphics))
}

fn start_drag(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    // Remember where on the object it was grabbed.
    let player = host(vm);
    let parent = player.node(id).parent.map_or(Default::default(), |p| player.world(p));
    let mouse = (player.mouse.x as f32 * 20.0, player.mouse.y as f32 * 20.0);
    let (x, y) = geom::apply(invert(parent), mouse.0, mouse.1);
    let matrix = player.node(id).matrix;
    let offset = if arg(args, 0).to_bool() { (0.0, 0.0) } else { (matrix.tx - x, matrix.ty - y) };
    let limits = arg(args, 1);
    let state = vec![
        this.clone(),
        Value::Number(offset.0 as f64),
        Value::Number(offset.1 as f64),
        limits,
    ];
    let state = vm.new_array(state);
    host(vm).kept.insert("drag", state);
    Ok(Value::Undefined)
}

/// Moves the object being dragged to the mouse.
pub fn drag(vm: &mut Vm) {
    let Some(state) = host(vm).kept.get("drag").cloned() else { return };
    let Some(items) = rp_avm2::builtins::array::items(vm, &state) else { return };
    let [target, Value::Number(dx), Value::Number(dy), limits] = &items[..] else { return };
    let Some(id) = node_of(vm, target) else { return };
    let player = host(vm);
    let parent = player.node(id).parent.map_or(Default::default(), |p| player.world(p));
    let (x, y) = (player.mouse.x as f32 * 20.0, player.mouse.y as f32 * 20.0);
    let (x, y) = geom::apply(invert(parent), x, y);
    let (mut x, mut y) = (x + *dx as f32, y + *dy as f32);
    if !limits.is_nothing() {
        let [left, top, width, height] = geom::fields(vm, limits).map(|n| (n * 20.0) as f32);
        x = x.min(left + width).max(left);
        y = y.min(top + height).max(top);
    }
    let node = host(vm).node_mut(id);
    (node.matrix.tx, node.matrix.ty) = (x.round(), y.round());
    node.scripted = true;
}

// ----- Containers -----

fn check_add(vm: &mut Vm, parent: Id, child: Id) -> Res<()> {
    if parent == child {
        let message = "An object cannot be added as a child of itself.";
        return Err(vm.error("ArgumentError", 2024, message));
    }
    if host(vm).ancestors(parent).any(|a| a == child) {
        let message = "An object cannot be added as a child to one of it's children (or children's children, etc.).";
        return Err(vm.error("ArgumentError", 2150, message));
    }
    Ok(())
}

fn child_index(vm: &mut Vm, parent: Id, child: Id) -> Res<usize> {
    match host(vm).node(parent).children.iter().position(|c| *c == child) {
        Some(index) => Ok(index),
        None => {
            let message = "The supplied DisplayObject must be a child of the caller.";
            Err(vm.error("ArgumentError", 2025, message))
        }
    }
}

fn index_arg(vm: &mut Vm, args: &[Value], at: usize, limit: usize) -> Res<usize> {
    let index = int_arg(vm, args, at, 0)?;
    if index < 0 || index as usize >= limit {
        return Err(vm.error("RangeError", 2006, "The supplied index is out of bounds."));
    }
    Ok(index as usize)
}

fn add_child(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let child = child_arg(vm, args, "child")?;
    check_add(vm, id, child)?;
    stage::insert_child(vm, id, child, usize::MAX)?;
    Ok(arg(args, 0))
}

fn swap(vm: &mut Vm, id: Id, a: usize, b: usize) {
    let player = host(vm);
    let children = &mut player.node_mut(id).children;
    children.swap(a, b);
    let moved = [children[a], children[b]];
    for child in moved {
        player.node_mut(child).depth = 0;
    }
}

fn register_container(vm: &mut Vm) {
    let mouse_children: Accessor = flag!(mouse_children);
    vm.define("flash.display", "DisplayObjectContainer", "InteractiveObject")
        .slot("tabChildren", Value::Bool(true), Type::Bool)
        .accessor("mouseChildren", mouse_children.0, mouse_children.1)
        .getter("numChildren", |vm, this, _| {
            let id = this_id(vm, this)?;
            Ok(host(vm).node(id).children.len().into())
        })
        .method("addChild", add_child)
        .method("addChildAt", |vm, this, args| {
            let id = this_id(vm, this)?;
            let child = child_arg(vm, args, "child")?;
            check_add(vm, id, child)?;
            let count = host(vm).node(id).children.len();
            let index = index_arg(vm, args, 1, count + 1)?;
            stage::insert_child(vm, id, child, index)?;
            Ok(arg(args, 0))
        })
        .method("removeChild", |vm, this, args| {
            let id = this_id(vm, this)?;
            let child = child_arg(vm, args, "child")?;
            child_index(vm, id, child)?;
            stage::remove_child(vm, child)?;
            Ok(arg(args, 0))
        })
        .method("removeChildAt", |vm, this, args| {
            let id = this_id(vm, this)?;
            let count = host(vm).node(id).children.len();
            let index = index_arg(vm, args, 0, count)?;
            let child = host(vm).node(id).children[index];
            let object = object_of(vm, Some(child));
            stage::remove_child(vm, child)?;
            Ok(object)
        })
        .method("removeChildren", |vm, this, args| {
            let id = this_id(vm, this)?;
            let count = host(vm).node(id).children.len();
            if count == 0 && args.is_empty() {
                return Ok(Value::Undefined);
            }
            let from = int_arg(vm, args, 0, 0)?;
            let to = int_arg(vm, args, 1, i32::MAX)?;
            // Without an end, a start past the last child is no mistake.
            let (from, to) = if to == i32::MAX && from >= 0 {
                (from as usize, count)
            } else {
                (index_arg(vm, args, 0, count)?, index_arg(vm, args, 1, count)? + 1)
            };
            for child in host(vm).node(id).children.get(from..to).unwrap_or_default().to_vec() {
                if host(vm).has(child) && host(vm).node(child).parent == Some(id) {
                    stage::remove_child(vm, child)?;
                }
            }
            Ok(Value::Undefined)
        })
        .method("getChildAt", |vm, this, args| {
            let id = this_id(vm, this)?;
            let count = host(vm).node(id).children.len();
            let index = index_arg(vm, args, 0, count)?;
            let child = host(vm).node(id).children[index];
            Ok(object_of(vm, Some(child)))
        })
        .method("getChildByName", |vm, this, args| {
            let id = this_id(vm, this)?;
            let name = text_arg(vm, args, 0)?;
            let player = host(vm);
            let mut children = player.node(id).children.iter().copied();
            let found = children.find(|c| player.node(*c).name.as_ref() == Some(&name));
            Ok(object_of(vm, found))
        })
        .method("getChildIndex", |vm, this, args| {
            let id = this_id(vm, this)?;
            let child = child_arg(vm, args, "child")?;
            Ok(child_index(vm, id, child)?.into())
        })
        .method("setChildIndex", |vm, this, args| {
            let id = this_id(vm, this)?;
            let child = child_arg(vm, args, "child")?;
            let old = child_index(vm, id, child)?;
            let count = host(vm).node(id).children.len();
            let index = index_arg(vm, args, 1, count)?;
            let node = host(vm).node_mut(id);
            node.children.remove(old);
            node.children.insert(index, child);
            Ok(Value::Undefined)
        })
        .method("swapChildren", |vm, this, args| {
            let id = this_id(vm, this)?;
            let first = child_arg(vm, args, "child1")?;
            let second = child_arg(vm, args.get(1..).unwrap_or_default(), "child2")?;
            let (a, b) = (child_index(vm, id, first)?, child_index(vm, id, second)?);
            swap(vm, id, a, b);
            Ok(Value::Undefined)
        })
        .method("swapChildrenAt", |vm, this, args| {
            let id = this_id(vm, this)?;
            let count = host(vm).node(id).children.len();
            let (a, b) = (index_arg(vm, args, 0, count)?, index_arg(vm, args, 1, count)?);
            swap(vm, id, a, b);
            Ok(Value::Undefined)
        })
        .method("contains", |vm, this, args| {
            let id = this_id(vm, this)?;
            let child = child_arg(vm, args, "child")?;
            Ok(host(vm).ancestors(child).any(|a| a == id).into())
        })
        .method("getObjectsUnderPoint", |vm, this, args| {
            let id = this_id(vm, this)?;
            let [x, y] = geom::fields(vm, &arg(args, 0)).map(|n| (n * 20.0) as f32);
            let player = host(vm);
            let mut found = Vec::new();
            let mut pending = vec![id];
            while let Some(next) = pending.pop() {
                let node = player.node(next);
                pending.extend(node.children.iter().rev());
                let (lx, ly) = geom::apply(invert(player.world(next)), x, y);
                if next != id && player.covers(next, lx, ly) {
                    found.extend(node.object.map(Value::Object));
                }
            }
            Ok(vm.new_array(found))
        })
        .method("stopAllMovieClips", |vm, this, _| {
            let mut pending = vec![this_id(vm, this)?];
            while let Some(id) = pending.pop() {
                set_playing(vm, id, false);
                pending.extend(host(vm).node(id).children.iter().copied());
            }
            Ok(Value::Undefined)
        })
        .method("areInaccessibleObjectsUnderPoint", |_, _, _| Ok(Value::Bool(false)))
        .build();
}

// ----- Movie clips -----

/// Frame number, counted from 1, for a frame number or label. Numbers count
/// from the start of the scene, by default the current one.
fn find_frame(vm: &mut Vm, id: Id, value: &Value, scene: Option<&Str>) -> Res<i64> {
    let clip = host(vm).node(id).clip.as_ref();
    let Some((frames, now)) = clip.map(|c| (c.frames.clone(), c.frame)) else { return Ok(1) };
    let scenes = frames.scenes();
    let place = match scene {
        Some(name) => scenes.iter().find(|s| s.name == *name),
        None => scenes.get(frames.scene_at(now)),
    };
    let Some(place) = place else {
        let message = format!("Scene {} was not found.", scene.map_or("", |s| &**s));
        return Err(vm.error("ArgumentError", 2108, &message));
    };
    let number = match value {
        Value::Str(text) => {
            let inside = |f: usize| scene.is_none() || (place.first..place.first + place.len).contains(&f);
            if let Some((frame, _)) = frames.labels.iter().find(|(f, l)| l == text && inside(*f)) {
                return Ok(*frame as i64 + 1);
            }
            let number = rp_avm2::value::parse_number(text);
            if number.is_nan() || text.is_empty() {
                let own = host(vm).node(id).name.clone().unwrap_or_else(|| Str::new(""));
                let name = scene.unwrap_or(&own);
                let message = format!("Frame label {text} not found in scene {name}.");
                return Err(vm.error("ArgumentError", 2109, &message));
            }
            number
        }
        _ => vm.to_number(value)?,
    };
    let number = number as i64;
    Ok(if number == 0 { 0 } else { number.saturating_add(place.first as i64) })
}

fn go(vm: &mut Vm, this: &Value, args: &[Value], play: bool) -> Res<Value> {
    let id = this_id(vm, this)?;
    if args.is_empty() {
        let message = "Argument count mismatch. Expected 1, got 0.";
        return Err(vm.error("ArgumentError", 1063, message));
    }
    let scene = match args.get(1) {
        Some(scene) if !scene.is_nothing() => Some(vm.to_str(scene)?),
        _ => None,
    };
    let frame = find_frame(vm, id, &args[0], scene.as_ref())?;
    if frame == 0 && stage::is_running(vm, id) {
        return Ok(Value::Undefined);
    }
    stage::goto(vm, id, (frame - 1).max(0) as usize, play)?;
    Ok(Value::Undefined)
}

fn step_scene(vm: &mut Vm, this: &Value, by: i32) -> Res<Value> {
    let id = this_id(vm, this)?;
    let Some(clip) = &host(vm).node(id).clip else { return Ok(Value::Undefined) };
    let scenes = clip.frames.scenes();
    let wanted = clip.frames.scene_at(clip.frame).saturating_add_signed(by as isize);
    let first = scenes[wanted.min(scenes.len() - 1)].first;
    stage::goto(vm, id, first, true)?;
    Ok(Value::Undefined)
}

fn step(vm: &mut Vm, this: &Value, by: i64) -> Res<Value> {
    let id = this_id(vm, this)?;
    let Some(clip) = &host(vm).node(id).clip else { return Ok(Value::Undefined) };
    let frame = clip.frame as i64 + by;
    if frame >= 0 && (frame as usize) < clip.frames.len() {
        stage::goto(vm, id, frame as usize, false)?;
    }
    Ok(Value::Undefined)
}

fn add_frame_script(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    for pair in args.as_chunks::<2>().0 {
        let frame = vm.to_i32(&pair[0])?;
        let Some(clip) = &mut host(vm).node_mut(id).clip else { break };
        if frame < 0 {
            continue;
        }
        if pair[1].is_nothing() {
            clip.scripts.remove(&(frame as usize));
        } else {
            clip.scripts.insert(frame as usize, pair[1].clone());
        }
    }
    Ok(Value::Undefined)
}

fn new_label(vm: &mut Vm, frame: usize, name: &Str) -> Value {
    let label = vm.alloc(vm.native_class("FrameLabel"));
    let slots = &mut vm.get_mut(label).slots;
    let count = slots.len();
    slots[count - 2] = Value::Str(name.clone());
    slots[count - 1] = Value::from(frame + 1);
    Value::Object(label)
}

fn labels_of(vm: &mut Vm, frames: &Frames, scene: &Scene) -> Value {
    let inside = scene.first..scene.first + scene.len;
    let labels = frames.labels.iter().filter(|(frame, _)| inside.contains(frame));
    let labels = labels.map(|(frame, name)| new_label(vm, *frame - scene.first, name)).collect();
    vm.new_array(labels)
}

fn labels(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let clip = host(vm).node(id).clip.as_ref();
    let Some((frames, now)) = clip.map(|c| (c.frames.clone(), c.frame)) else {
        return Ok(vm.new_array(Vec::new()));
    };
    Ok(labels_of(vm, &frames, &frames.scenes()[frames.scene_at(now)]))
}

fn new_scene(vm: &mut Vm, frames: &Frames, scene: &Scene) -> Value {
    let object = vm.alloc(vm.native_class("Scene"));
    let labels = labels_of(vm, frames, scene);
    vm.get_mut(object).slots = vec![Value::Str(scene.name.clone()), labels, scene.len.into()];
    Value::Object(object)
}

fn current_scene(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let clip = host(vm).node(id).clip.as_ref();
    let Some((frames, now)) = clip.map(|c| (c.frames.clone(), c.frame)) else {
        return Ok(Value::Null);
    };
    Ok(new_scene(vm, &frames, &frames.scenes()[frames.scene_at(now)]))
}

fn all_scenes(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let frames = host(vm).node(id).clip.as_ref().map(|c| c.frames.clone());
    let mut scenes = Vec::new();
    for scene in frames.iter().flat_map(|f| f.scenes()) {
        if let Some(frames) = &frames {
            scenes.push(new_scene(vm, frames, &scene));
        }
    }
    Ok(vm.new_array(scenes))
}

fn frame_number(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    let Some(clip) = &host(vm).node(id).clip else { return Ok(Value::Int(0)) };
    if clip.frames.commands.is_empty() {
        return Ok(Value::Int(0));
    }
    // Counted from the start of the scene.
    let scene = &clip.frames.scenes()[clip.frames.scene_at(clip.frame)];
    Ok((clip.frame.saturating_sub(scene.first) + 1).into())
}

fn frame_count(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let id = this_id(vm, this)?;
    Ok(host(vm).node(id).clip.as_ref().map_or(1, |c| c.frames.len()).into())
}

fn register_clip(vm: &mut Vm) {
    vm.define("flash.display", "FrameLabel", "EventDispatcher")
        .slot("name", Value::Null, Type::Str)
        .slot("frame", Value::Int(0), Type::Int)
        .build();
    vm.define("flash.display", "Scene", "Object")
        .slot("name", Value::Null, Type::Str)
        .slot("labels", Value::Null, Type::Any)
        .slot("numFrames", Value::Int(0), Type::Int)
        .build();
    vm.define("flash.display", "MovieClip", "Sprite")
        .dynamic()
        .slot("enabled", Value::Bool(true), Type::Bool)
        .slot("trackAsMenu", Value::Bool(false), Type::Bool)
        .getter("currentFrame", frame_number)
        .getter("totalFrames", frame_count)
        .getter("framesLoaded", frame_count)
        .getter("isPlaying", |vm, this, _| {
            let id = this_id(vm, this)?;
            let clip = host(vm).node(id).clip.as_ref();
            Ok(clip.is_some_and(|c| c.play_flag && c.frames.len() > 1).into())
        })
        .getter("currentLabel", |vm, this, _| {
            let id = this_id(vm, this)?;
            let Some(clip) = &host(vm).node(id).clip else { return Ok(Value::Null) };
            let label = clip.frames.labels.iter().rev().find(|(f, _)| *f <= clip.frame);
            Ok(label.map_or(Value::Null, |(_, l)| Value::Str(l.clone())))
        })
        .getter("currentFrameLabel", |vm, this, _| {
            let id = this_id(vm, this)?;
            let Some(clip) = &host(vm).node(id).clip else { return Ok(Value::Null) };
            let label = clip.frames.labels.iter().find(|(f, _)| *f == clip.frame);
            Ok(label.map_or(Value::Null, |(_, l)| Value::Str(l.clone())))
        })
        .getter("currentLabels", labels)
        .getter("currentScene", current_scene)
        .getter("scenes", all_scenes)
        .method("play", |vm, this, _| {
            let id = this_id(vm, this)?;
            set_playing(vm, id, true);
            Ok(Value::Undefined)
        })
        .method("stop", |vm, this, _| {
            let id = this_id(vm, this)?;
            set_playing(vm, id, false);
            if let Some(clip) = &mut host(vm).node_mut(id).clip {
                clip.play_flag = false;
            }
            Ok(Value::Undefined)
        })
        .method("gotoAndPlay", |vm, t, a| go(vm, t, a, true))
        .method("gotoAndStop", |vm, t, a| go(vm, t, a, false))
        .method("nextFrame", |vm, t, _| step(vm, t, 1))
        .method("prevFrame", |vm, t, _| step(vm, t, -1))
        .method("nextScene", |vm, t, _| step_scene(vm, t, 1))
        .method("prevScene", |vm, t, _| step_scene(vm, t, -1))
        .method("addFrameScript", add_frame_script)
        .build();
}

// ----- Stage -----

fn register_stage(vm: &mut Vm) {
    vm.define("flash.display", "Stage", "DisplayObjectContainer")
        .slot("align", Value::str(""), Type::Str)
        .slot("scaleMode", Value::str("showAll"), Type::Str)
        .slot("quality", Value::str("HIGH"), Type::Str)
        .slot("displayState", Value::str("normal"), Type::Str)
        .slot("showDefaultContextMenu", Value::Bool(true), Type::Bool)
        .slot("stageFocusRect", Value::Bool(true), Type::Bool)
        .slot("fullScreenSourceRect", Value::Null, Type::Any)
        .slot("mouseLock", Value::Bool(false), Type::Bool)
        .getter("stageWidth", |vm, _, _| Ok(Value::Int(host(vm).width as i32)))
        .getter("stageHeight", |vm, _, _| Ok(Value::Int(host(vm).height as i32)))
        .getter("fullScreenWidth", |vm, _, _| Ok(Value::Uint(host(vm).width as u32)))
        .getter("fullScreenHeight", |vm, _, _| Ok(Value::Uint(host(vm).height as u32)))
        .getter("contentsScaleFactor", |_, _, _| Ok(Value::Number(1.0)))
        .getter("stageVideos", |vm, _, _| Ok(vm.new_vector(Type::Object, Vec::new())))
        .getter("stage3Ds", |vm, _, _| Ok(vm.new_vector(Type::Object, Vec::new())))
        .getter("allowsFullScreen", |_, _, _| Ok(Value::Bool(false)))
        .accessor(
            "frameRate",
            |vm, _, _| Ok(host(vm).frame_rate.into()),
            |vm, _, args| {
                let rate = number_arg(vm, args, 0, 0.0)?;
                host(vm).frame_rate = if rate >= 0.01 { rate.min(1000.0) } else { 0.01 };
                Ok(Value::Undefined)
            },
        )
        .accessor(
            "color",
            |vm, _, _| {
                let [r, g, b, _] = host(vm).background.map(u32::from);
                Ok((0xFF00_0000 | r << 16 | g << 8 | b).into())
            },
            |vm, _, args| {
                let color = int_arg(vm, args, 0, 0)? as u32;
                host(vm).background = crate::graphics::color(color, 1.0);
                Ok(Value::Undefined)
            },
        )
        .accessor(
            "focus",
            |vm, _, _| {
                let focus = host(vm).focus;
                Ok(object_of(vm, focus))
            },
            |vm, _, args| {
                let target = node_of(vm, &arg(args, 0));
                crate::input::set_focus(vm, target)?;
                Ok(Value::Undefined)
            },
        )
        .method("invalidate", |vm, _, _| {
            host(vm).invalidated = true;
            Ok(Value::Undefined)
        })
        .method("isFocusInaccessible", |_, _, _| Ok(Value::Bool(false)))
        .method("toString", object_to_string)
        .build();
    for (name, values) in [
        ("StageAlign", &[
            ("BOTTOM", "B"),
            ("BOTTOM_LEFT", "BL"),
            ("BOTTOM_RIGHT", "BR"),
            ("LEFT", "L"),
            ("RIGHT", "R"),
            ("TOP", "T"),
            ("TOP_LEFT", "TL"),
            ("TOP_RIGHT", "TR"),
        ][..]),
        ("StageScaleMode", &[
            ("EXACT_FIT", "exactFit"),
            ("NO_BORDER", "noBorder"),
            ("NO_SCALE", "noScale"),
            ("SHOW_ALL", "showAll"),
        ]),
        ("StageQuality", &[
            ("BEST", "best"),
            ("HIGH", "high"),
            ("LOW", "low"),
            ("MEDIUM", "medium"),
        ]),
        ("StageDisplayState", &[
            ("FULL_SCREEN", "fullScreen"),
            ("FULL_SCREEN_INTERACTIVE", "fullScreenInteractive"),
            ("NORMAL", "normal"),
        ]),
        ("BlendMode", &[
            ("ADD", "add"),
            ("ALPHA", "alpha"),
            ("DARKEN", "darken"),
            ("DIFFERENCE", "difference"),
            ("ERASE", "erase"),
            ("HARDLIGHT", "hardlight"),
            ("INVERT", "invert"),
            ("LAYER", "layer"),
            ("LIGHTEN", "lighten"),
            ("MULTIPLY", "multiply"),
            ("NORMAL", "normal"),
            ("OVERLAY", "overlay"),
            ("SCREEN", "screen"),
            ("SHADER", "shader"),
            ("SUBTRACT", "subtract"),
        ]),
        ("LineScaleMode", &[
            ("HORIZONTAL", "horizontal"),
            ("NONE", "none"),
            ("NORMAL", "normal"),
            ("VERTICAL", "vertical"),
        ]),
        ("CapsStyle", &[("NONE", "none"), ("ROUND", "round"), ("SQUARE", "square")]),
        ("JointStyle", &[("BEVEL", "bevel"), ("MITER", "miter"), ("ROUND", "round")]),
        ("GradientType", &[("LINEAR", "linear"), ("RADIAL", "radial")]),
        ("SpreadMethod", &[("PAD", "pad"), ("REFLECT", "reflect"), ("REPEAT", "repeat")]),
        ("InterpolationMethod", &[("LINEAR_RGB", "linearRGB"), ("RGB", "rgb")]),
        ("PixelSnapping", &[("ALWAYS", "always"), ("AUTO", "auto"), ("NEVER", "never")]),
    ] {
        vm.define("flash.display", name, "Object").constants(values).build();
    }
    vm.define("flash.display", "GraphicsPathCommand", "Object")
        .constant("NO_OP", 0)
        .constant("MOVE_TO", 1)
        .constant("LINE_TO", 2)
        .constant("CURVE_TO", 3)
        .constant("WIDE_MOVE_TO", 4)
        .constant("WIDE_LINE_TO", 5)
        .constant("CUBIC_CURVE_TO", 6)
        .build();
}

/// Makes the script side of the stage and the main LoaderInfo.
pub fn start(vm: &mut Vm) {
    let object = vm.alloc(vm.native_class("Stage"));
    let player = host(vm);
    let stage = player.stage;
    player.node_mut(stage).object = Some(object);
    vm.get_mut(object).native = Native::Host(stage);
}
