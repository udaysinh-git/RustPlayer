//! Turns mouse and keyboard input into events.

use rp_avm2::{Res, Value, Vm};
use rp_core::Input;

use crate::events::{dispatch, get, make};
use crate::geom::{apply, invert};
use crate::stage::{Id, host};

const DOUBLE_CLICK: f64 = 500.0;

fn send(vm: &mut Vm, target: Id, kind: &str, related: Option<Id>, delta: i32) -> Res<()> {
    let player = host(vm);
    if !player.has(target) || !player.listened.contains(kind) {
        return Ok(());
    }
    let Some(object) = player.node(target).object.map(Value::Object) else { return Ok(()) };
    let related = related.filter(|id| player.has(*id)).and_then(|id| player.node(id).object);
    let (x, y) = (player.mouse.x, player.mouse.y);
    let (lx, ly) = apply(invert(player.world(target)), x as f32 * 20.0, y as f32 * 20.0);
    let [ctrl, shift] = [17, 16].map(|key| Value::Bool(player.keys.contains(&key)));
    let rest = [
        Value::Number(lx as f64 / 20.0),
        Value::Number(ly as f64 / 20.0),
        related.map_or(Value::Null, Value::Object),
        ctrl,
        Value::Bool(false),
        shift,
        Value::Bool(player.mouse.down),
        Value::Int(delta),
        Value::Number(x),
        Value::Number(y),
    ];
    let bubbles = !kind.starts_with("roll");
    let event = make(vm, "MouseEvent", kind, bubbles, &rest)?;
    dispatch(vm, &object, &event)?;
    Ok(())
}

/// Tells objects that the mouse went from one to another.
fn move_over(vm: &mut Vm, new: Id) -> Res<()> {
    let old = host(vm).mouse.over.filter(|id| host(vm).has(*id));
    if old == Some(new) {
        return Ok(());
    }
    host(vm).mouse.over = Some(new);
    let player = host(vm);
    let before: Vec<Id> = old.map_or(Vec::new(), |id| player.ancestors(id).collect());
    let after: Vec<Id> = player.ancestors(new).collect();
    if let Some(old) = old {
        send(vm, old, "mouseOut", Some(new), 0)?;
        for id in before.iter().filter(|id| !after.contains(id)) {
            send(vm, *id, "rollOut", Some(new), 0)?;
        }
    }
    for id in after.iter().rev().filter(|id| !before.contains(id)) {
        send(vm, *id, "rollOver", old, 0)?;
    }
    if host(vm).has(new) {
        send(vm, new, "mouseOver", old, 0)?;
    }
    Ok(())
}

fn under_mouse(vm: &mut Vm) -> Id {
    host(vm).under_mouse()
}

pub fn handle(vm: &mut Vm, input: &Input) -> Res<()> {
    let mouse = &mut host(vm).mouse;
    let moved = (mouse.x, mouse.y) != (input.mouse.0 as f64, input.mouse.1 as f64);
    (mouse.x, mouse.y) = (input.mouse.0 as f64, input.mouse.1 as f64);
    let mut target = under_mouse(vm);
    move_over(vm, target)?;
    if moved {
        send(vm, target, "mouseMove", None, 0)?;
        crate::display::drag(vm);
    }
    // A quick click can start and end within one frame.
    let clicks = if input.clicked && !input.mouse_down && !host(vm).mouse.down {
        vec![true, false]
    } else {
        vec![input.mouse_down]
    };
    for down in clicks {
        if down == host(vm).mouse.down {
            continue;
        }
        host(vm).mouse.down = down;
        target = under_mouse(vm);
        if down {
            host(vm).mouse.pressed = Some(target);
            set_focus(vm, Some(target))?;
            send(vm, target, "mouseDown", None, 0)?;
            continue;
        }
        send(vm, target, "mouseUp", None, 0)?;
        let pressed = host(vm).mouse.pressed.take();
        if pressed != Some(target) {
            if let Some(pressed) = pressed {
                send(vm, pressed, "releaseOutside", None, 0)?;
            }
            continue;
        }
        let now = host(vm).time;
        let last = host(vm).mouse.last_click.take();
        let double = last.is_some_and(|(id, at)| id == target && now - at < DOUBLE_CLICK);
        let object = host(vm).has(target).then(|| host(vm).node(target).object).flatten();
        let wants = match object {
            Some(object) => get(vm, &Value::Object(object), "doubleClickEnabled")?.to_bool(),
            None => false,
        };
        if double && wants {
            send(vm, target, "doubleClick", None, 0)?;
        } else {
            host(vm).mouse.last_click = Some((target, now));
            send(vm, target, "click", None, 0)?;
        }
    }
    if input.wheel != 0.0 {
        let target = under_mouse(vm);
        send(vm, target, "mouseWheel", None, (input.wheel * 3.0) as i32)?;
    }
    for key in &input.keys {
        let player = host(vm);
        let kind = if key.down { "keyDown" } else { "keyUp" };
        if key.down {
            player.keys.insert(key.code);
        } else {
            player.keys.remove(&key.code);
        }
        let [ctrl, shift] = [17, 16].map(|key| Value::Bool(player.keys.contains(&key)));
        let focus = player.focus.filter(|id| player.on_stage(*id)).unwrap_or(player.stage);
        let Some(object) = player.node(focus).object.map(Value::Object) else { continue };
        let rest = [
            Value::Uint(key.character),
            Value::Uint(key.code),
            Value::Uint(0),
            ctrl,
            Value::Bool(false),
            shift,
        ];
        let event = make(vm, "KeyboardEvent", kind, true, &rest)?;
        dispatch(vm, &object, &event)?;
    }
    Ok(())
}

/// Gives the keyboard to an object. The stage counts as nothing.
pub fn set_focus(vm: &mut Vm, target: Option<Id>) -> Res<()> {
    let player = host(vm);
    let new = target.filter(|id| *id != player.stage);
    let old = player.focus.filter(|id| player.has(*id));
    if old == new {
        return Ok(());
    }
    player.focus = new;
    for (id, kind, other) in [(old, "focusOut", new), (new, "focusIn", old)] {
        let player = host(vm);
        if !player.listened.contains(kind) {
            continue;
        }
        let object = |id: Option<Id>| {
            id.filter(|id| player.has(*id)).and_then(|id| player.node(id).object).map(Value::Object)
        };
        if let Some(target) = object(id) {
            let related = object(other).unwrap_or(Value::Null);
            let event = make(vm, "FocusEvent", kind, true, &[related])?;
            dispatch(vm, &target, &event)?;
        }
    }
    Ok(())
}
