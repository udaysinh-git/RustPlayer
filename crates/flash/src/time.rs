//! flash.utils.Timer, setTimeout and setInterval.

use rp_avm2::builtins::{Function, arg, int_arg, number_arg};
use rp_avm2::{Kind, Res, Value, Vm};

use crate::events::{self, get, set};
use crate::stage::{host, report};

pub struct Timer {
    id: u32,
    /// A Timer object, or a function with its arguments.
    target: Value,
    args: Option<Vec<Value>>,
    delay: f64,
    next: f64,
    once: bool,
}

impl Timer {
    /// Reports the values this timer keeps alive.
    pub fn values(&self, found: &mut dyn FnMut(&Value)) {
        found(&self.target);
        self.args.iter().flatten().for_each(found);
    }
}

pub const FUNCTIONS: &[Function] = &[
    ("flash.utils", "setTimeout", |vm, _, args| start(vm, args, true)),
    ("flash.utils", "setInterval", |vm, _, args| start(vm, args, false)),
    ("flash.utils", "clearTimeout", clear),
    ("flash.utils", "clearInterval", clear),
];

fn start(vm: &mut Vm, args: &[Value], once: bool) -> Res<Value> {
    let delay = number_arg(vm, args, 1, 0.0)?;
    let rest = args.get(2..).unwrap_or_default().to_vec();
    Ok(add(vm, arg(args, 0), Some(rest), delay, once).into())
}

/// Calls a function once, after the current scripts are done.
pub fn call_later(vm: &mut Vm, function: Value, args: Vec<Value>) {
    add(vm, function, Some(args), 0.0, true);
}

fn clear(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let id = int_arg(vm, args, 0, 0)? as u32;
    host(vm).timers.retain(|t| t.id != id || t.args.is_none());
    Ok(Value::Undefined)
}

fn add(vm: &mut Vm, target: Value, args: Option<Vec<Value>>, delay: f64, once: bool) -> u32 {
    let player = host(vm);
    let id = player.next_timer;
    player.next_timer += 1;
    // Flash never runs a timer more often than this.
    let delay = if delay >= 10.0 { delay } else { 10.0 };
    let next = player.time + delay;
    player.timers.push(Timer { id, target, args, delay, next, once });
    id
}

/// Moves the clock and runs everything that is due, earliest first.
pub fn advance(vm: &mut Vm, milliseconds: f64) -> Res<()> {
    let end = host(vm).time + milliseconds;
    loop {
        let player = host(vm);
        let due = player.timers.iter_mut().filter(|t| t.next <= end);
        let Some(timer) = due.min_by(|a, b| a.next.total_cmp(&b.next)) else { break };
        player.time = player.time.max(timer.next);
        timer.next += timer.delay;
        let (id, target, args) = (timer.id, timer.target.clone(), timer.args.clone());
        if timer.once {
            player.timers.retain(|t| t.id != id);
        }
        match args {
            Some(args) => {
                let result = vm.call_value(&target, &Value::Null, &args);
                report(vm, result)?;
            }
            None => fire(vm, &target)?,
        }
    }
    host(vm).time = end;
    Ok(())
}

/// One tick of a Timer object.
fn fire(vm: &mut Vm, timer: &Value) -> Res<()> {
    let count = get(vm, timer, "currentCount")?;
    let count = vm.to_i32(&count)? + 1;
    let repeat = get(vm, timer, "repeatCount")?;
    let repeat = vm.to_i32(&repeat)?;
    set(vm, timer, COUNT, Value::Int(count))?;
    let event = events::make(vm, "TimerEvent", "timer", false, &[])?;
    events::dispatch(vm, timer, &event)?;
    // A listener may have stopped or reset it.
    let count = get(vm, timer, "currentCount")?;
    if repeat > 0 && vm.to_i32(&count)? >= repeat && is_running(vm, timer) {
        stop(vm, timer);
        let event = events::make(vm, "TimerEvent", "timerComplete", false, &[])?;
        events::dispatch(vm, timer, &event)?;
    }
    Ok(())
}

fn is_running(vm: &mut Vm, timer: &Value) -> bool {
    let object = timer.object();
    host(vm).timers.iter().any(|t| t.args.is_none() && t.target.object() == object)
}

fn stop(vm: &mut Vm, timer: &Value) {
    let object = timer.object();
    host(vm).timers.retain(|t| t.args.is_some() || t.target.object() != object);
}

const COUNT: &str = "\0count";
const DELAY: &str = "\0delay";

pub fn register(vm: &mut Vm) {
    vm.define("flash.utils", "Timer", "EventDispatcher")
        .slot(DELAY, Value::Number(0.0), Kind::Number)
        .slot(COUNT, Value::Int(0), Kind::Int)
        .slot("repeatCount", Value::Int(0), Kind::Int)
        .init(|vm, this, args| {
            let delay = number_arg(vm, args, 0, 0.0)?;
            check_delay(vm, delay)?;
            set(vm, this, DELAY, Value::Number(delay))?;
            let repeat = int_arg(vm, args, 1, 0)?;
            set(vm, this, "repeatCount", Value::Int(repeat))
        })
        .getter("currentCount", |vm, this, _| get(vm, this, COUNT))
        .getter("running", |vm, this, _| Ok(is_running(vm, this).into()))
        .accessor(
            "delay",
            |vm, this, _| get(vm, this, DELAY),
            |vm, this, args| {
                let delay = number_arg(vm, args, 0, 0.0)?;
                check_delay(vm, delay)?;
                set(vm, this, DELAY, Value::Number(delay))?;
                if is_running(vm, this) {
                    stop(vm, this);
                    add(vm, this.clone(), None, delay, false);
                }
                Ok(Value::Undefined)
            },
        )
        .method("start", |vm, this, _| {
            let count = get(vm, this, COUNT)?;
            let repeat = get(vm, this, "repeatCount")?;
            let (count, repeat) = (vm.to_i32(&count)?, vm.to_i32(&repeat)?);
            if !is_running(vm, this) && (repeat <= 0 || count < repeat) {
                let delay = get(vm, this, DELAY)?;
                let delay = vm.to_number(&delay)?;
                add(vm, this.clone(), None, delay, false);
            }
            Ok(Value::Undefined)
        })
        .method("stop", |vm, this, _| {
            stop(vm, this);
            Ok(Value::Undefined)
        })
        .method("reset", |vm, this, _| {
            stop(vm, this);
            set(vm, this, COUNT, Value::Int(0))
        })
        .build();
}

fn check_delay(vm: &mut Vm, delay: f64) -> Res<()> {
    if delay >= 0.0 && delay.is_finite() {
        return Ok(());
    }
    Err(vm.error("RangeError", 2066, "The Timer delay specified is out of range."))
}
