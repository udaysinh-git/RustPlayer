//! Runs the ActionScript 3 code of a movie.

use std::time::{Duration, Instant};

use rp_avm2::vm::Vm;
use rp_avm2::{Res, builtins};
use rp_swf::Movie;

const TIME_LIMIT: Duration = Duration::from_secs(15);

/// Runs all scripts and creates the main class. Returns what was traced, and
/// the error that stopped the movie if there was one.
pub fn run(movie: &Movie) -> (Vec<String>, Option<String>) {
    let mut vm = Vm::new();
    register(&mut vm);
    vm.publish(builtins::FUNCTIONS, &builtins::constants());
    vm.deadline = Some(Instant::now() + TIME_LIMIT);
    let error = start(&mut vm, movie).err().map(|e| vm.describe(e));
    (std::mem::take(&mut vm.output), error)
}

fn start(vm: &mut Vm, movie: &Movie) -> Res<()> {
    let domain = vm.new_domain(0);
    for script in &movie.scripts {
        let unit = vm.load_abc(&script.data, domain)?;
        if !script.lazy {
            vm.run_unit(&unit)?;
        }
    }
    if let Some((_, name)) = movie.symbols.iter().find(|(id, _)| *id == 0)
        && let Some(class) = vm.find_class(domain, name)?
    {
        vm.construct_value(&class, &[])?;
    }
    Ok(())
}

/// Placeholders so that main classes have something to extend.
fn register(vm: &mut Vm) {
    for (package, name, base) in [
        ("flash.events", "EventDispatcher", "Object"),
        ("flash.display", "DisplayObject", "EventDispatcher"),
        ("flash.display", "InteractiveObject", "DisplayObject"),
        ("flash.display", "DisplayObjectContainer", "InteractiveObject"),
        ("flash.display", "Sprite", "DisplayObjectContainer"),
    ] {
        vm.define(package, name, base).init(builtins::nothing).build();
    }
    vm.define("flash.display", "MovieClip", "Sprite").dynamic().init(builtins::nothing).build();
}
