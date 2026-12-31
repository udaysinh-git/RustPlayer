//! Compiles small programs, runs them and looks at what they print.

use rp_as3::{Source, compile};
use rp_avm2::{Vm, builtins};

fn source(name: &str, text: &str) -> Source {
    Source { name: name.into(), text: text.into() }
}

fn run_all(sources: &[Source]) -> Vec<String> {
    let code = compile(sources).unwrap_or_else(|p| panic!("{p:?}"));
    let mut vm = Vm::new();
    let constants = builtins::constants(&mut vm);
    vm.publish(builtins::FUNCTIONS, &constants);
    let domain = vm.new_domain(0);
    let result = vm.load_abc(&code, domain).and_then(|unit| vm.run_unit(&unit));
    if let Err(error) = result {
        let error = vm.describe(error);
        panic!("{error}\nafter {:?}", vm.output);
    }
    std::mem::take(&mut vm.output)
}

fn check(text: &str, expected: &[&str]) {
    assert_eq!(run_all(&[source("Test.as", text)]), expected, "{text}");
}

#[test]
fn values_and_operators() {
    check("trace(1 + 2 * 3, 7 % 4, 1 << 4, -1 >>> 28, 5 / 2, 'a' + 1, !true, ~5)", &["7 3 16 15 2.5 a1 false -6"]);
    check("var a = 5; a += 2; a -= 1; a *= 3; trace(a++, a, ++a, a--, --a)", &["18 19 20 20 18"]);
    check("trace(1 < 2, 2 <= 1, 'b' > 'a', 1 == '1', 1 === 1, null != undefined, NaN >= 1)", &[
        "true false true true true false false",
    ]);
    check("trace(null || 'x', 0 && y, true ? 1 : 2, (1, 2), typeof nothing, typeof 1, void 0)", &[
        "x 0 1 2 undefined number undefined",
    ]);
    check("var o = {a: 1, 'b c': [1, , 3]}; trace(o.a, o['b c'].length, 'a' in o, delete o.a, o.a)", &[
        "1 3 true true undefined",
    ]);
    check("var x; x ||= 4; x &&= x + 1; trace(x); var o = {n: 1}; o.n <<= 3; o['n'] += 1; trace(o.n++, o['n']--, o.n)", &[
        "5", "9 10 9",
    ]);
    check("trace(4000000000, 0xFF, 1e21, 0.1, -129, 70000)", &["4000000000 255 1e+21 0.1 -129 70000"]);
    check("trace('A-b'.replace(/[a-z]/gi, '*'), /x\\/y/.test('x/y'))", &["*-* true"]);
}

#[test]
fn loops_and_jumps() {
    check("for (var i:int = 0; i < 5; i++) { if (i == 1) continue; if (i == 4) break; trace(i) }", &["0", "2", "3"]);
    check("var n = 3; while (n) { n--; } do { n++ } while (n < 2 && n != 5); trace(n)", &["2"]);
    check("outer: for (var a = 0; a < 3; a++) { for (var b = 0; b < 3; b++) { if (b == 1) continue outer; if (a == 2) break outer; trace(a, b) } }", &[
        "0 0", "1 0",
    ]);
    check("var s = 0; for each (var v in [1, 2, 3]) s += v; for (var k in {x: 1}) trace(k); trace(s)", &["x", "6"]);
    let switch = "function f(n) { switch (n) { case 1: trace('one'); case 2: trace('two'); break; default: trace('other'); case 3: trace('three') } }";
    check(&format!("{switch} f(1); f(2); f(3); f(9)"), &["one", "two", "two", "three", "other", "three"]);
    check("block: { trace(1); if (true) break block; trace(2) } trace(3)", &["1", "3"]);
}

#[test]
fn functions_and_closures() {
    check("function add(a:int, b:int = 10, ...rest):int { return a + b + rest.length } trace(add(1), add(1, 2), add(1, 2, 3, 4))", &[
        "11 3 5",
    ]);
    check("function counter() { var n = 0; return function() { return ++n } } var c = counter(); c(); trace(c(), counter()())", &[
        "2 1",
    ]);
    check("function f() { return arguments.length } trace(f(1, 2, 3))", &["3"]);
    check("function f(a) { return inner(2); function inner(b) { return a + b } } trace(f(5))", &["7"]);
    check("trace((function fact(n) { return n < 2 ? 1 : n * fact(n - 1) })(5))", &["120"]);
    check("function f():int { var x:int = 2.9; var y:uint = '7'; return x + y } trace(f())", &["9"]);
}

#[test]
fn errors() {
    check("try { throw new Error('bad') } catch (e:TypeError) { trace(1) } catch (e:Error) { trace(e.message) } finally { trace('end') }", &[
        "bad", "end",
    ]);
    check("function f() { try { return 'value' } finally { trace('first') } } trace(f())", &["first", "value"]);
    check("function f() { try { try { throw 1 } finally { trace('in') } } catch (e) { return e } return 0 } trace(f())", &["in", "1"]);
    check("for (var i = 0; i < 3; i++) { try { if (i == 1) continue; if (i == 2) break; trace(i) } finally { trace('f' + i) } }", &[
        "0", "f0", "f1", "f2",
    ]);
    check("function f() { try { throw 5 } catch (e) { return function() { return e + 1 } } } trace(f()())", &["6"]);
    check("function f() { try { return 1 } catch (e) { trace('no') } finally { throw 2 } } try { f() } catch (e) { trace(e) }", &["2"]);
}

#[test]
fn classes() {
    let animals = "package { public class Test {} }
        interface Named { function get name():String; }
        class Animal implements Named {
            public static const LEGS:int = 4;
            private static var count:int = 0;
            protected var _name:String;
            private var secret:int = count + 1;
            public const id:int = 7;
            public function Animal(name:String = 'thing') { _name = name; count++ }
            public function get name():String { return _name }
            public function set name(value:String):void { _name = value }
            public function speak():String { return name + ' ' + secret }
            public static function total():int { return count }
        }
        class Dog extends Animal {
            private var secret:int = 100;
            public function Dog() { super('dog') }
            override public function speak():String { return 'woof ' + super.speak() + ' ' + secret + ' ' + LEGS }
        }
        dynamic class Bag { }";
    check(&format!("{animals} var d:Dog = new Dog(); trace(d.speak(), d is Animal, d is Named, d as Bag, d.id)"), &[
        "woof dog 1 100 4 true true null 7",
    ]);
    check(&format!("{animals} new Animal(); var a = new Animal(); a.name += '!'; trace(a.name, a.speak(), Animal.total())"), &[
        "thing! thing! 2 2",
    ]);
    check(&format!("{animals} var b = new Bag(); b.x = 1; b.f = function(n) {{ return n + this.x }}; trace(b.f(2), b['f'](3))"), &["3 4"]);
}

#[test]
fn vectors() {
    check("var v:Vector.<int> = new <int>[3, 1, 2]; v.push(4); trace(v, v.length, v[0]); var w = new Vector.<Vector.<int>>(); w.push(v); trace(w[0][1])", &[
        "3,1,2,4 4 3", "1",
    ]);
}

#[test]
fn several_files() {
    let main = "package game { import game.parts.Wheel; import game.parts.*;
        public class Main { public function Main() { trace(new Wheel(3).turn(), new game.parts.Wheel(4).turn(), Car.make()) } } }
        new game.Main()";
    let wheel = "package game.parts { public class Wheel extends Part { public function Wheel(n:int) { size = n }
        public function turn():int { return size * unit } } }";
    let part = "package game.parts { public class Part { protected var size:int; protected static var unit:int = 2 } }";
    let car = "package game { internal class Car { internal static function make():String { return 'car' } } }";
    let sources = [source("Main.as", main), source("Wheel.as", wheel), source("Part.as", part), source("Car.as", car)];
    assert_eq!(run_all(&sources), ["6 8 car"]);
}

#[test]
fn namespaces() {
    let text = "package { public class Test {} }
        namespace good = 'http://example.com/good';
        namespace bad;
        class Pair {
            good var x = 1; bad var x = 2;
            good function name() { return 'good' + good::x }
            bad function name() { return 'bad' + this.bad::x }
        }
        var p = new Pair(); var space = bad;
        trace(p.good::name(), p.bad::name(), p.space::name(), p.good::['x'], p.space::['x']);
        p.good::x += 5; p.space::x++; p.space::['x'] *= 2; trace(p.good::x, p.bad::x);
        use namespace good;
        trace(p.x, 'x'.AS3::charCodeAt(0), good)";
    check(text, &["good1 bad2 bad2 1 2", "6 6", "6 120 http://example.com/good"]);
    let proxy = "import flash.utils.*;
        class Any extends Proxy { flash_proxy override function getProperty(name:*):* { return 'got ' + name } }
        trace(new Any().thing)";
    check(proxy, &["got thing"]);
    let problems = compile(&[source("A.as", "class A { missing var x }")]).unwrap_err();
    assert_eq!(problems[0].message, "there is no namespace called missing");
}

#[test]
fn with_objects() {
    check("var o = {a: 1}; var b = 2; with (o) { a = b + 1; b = 5 } trace(o.a, b)", &["3 5"]);
    check("function f(a, c) { for each (var o in [{a: 5}, {}]) { with (o) { a++; if (c) continue; c = a } } return a + ' ' + o.a + ' ' + c } trace(f(1, 0))", &[
        "2 undefined 6",
    ]);
    check("function f() { var n = 1; with ({m: 2}) { try { throw m } catch (e) { n += e } } return n } trace(f())", &["3"]);
}

#[test]
fn inherited_members() {
    let classes = "class A { protected function f() { return 'A' } public function a() { return f() } }
        class B extends A { }
        class C extends B { override protected function f() { return 'C' + super.f() } public static const ONE = new C(); }";
    check(&format!("{classes} trace(new C().a(), C.ONE.a(), new B().a())"), &["CA CA A"]);
    check("function Old() { this.n = 1 } Old.prototype.next = function() { return ++this.n }; trace(new Old().next())", &["2"]);
    check("{ class Inside { public function toString() { return 'in' } } } interface I { { trace('no') } } trace(new Inside())", &["in"]);
}

#[test]
fn errors_know_their_line() {
    let text = "function a() {\n  var x = null;\n  x.y = 1;\n}\nfunction b() {\n  a();\n}\ntry { b() } catch (e) { }\n\nb();\n";
    let code = compile(&[source("Test.as", text)]).unwrap();
    let mut vm = Vm::new();
    let constants = builtins::constants(&mut vm);
    vm.publish(builtins::FUNCTIONS, &constants);
    let domain = vm.new_domain(0);
    let unit = vm.load_abc(&code, domain).unwrap_or_else(|_| panic!("loads"));
    let Err(error) = vm.run_unit(&unit) else { panic!("this fails") };
    let error = vm.describe(error);
    let places: Vec<&str> = error.lines().skip(1).filter_map(|line| line.rsplit_once('(')).map(|(_, p)| p).collect();
    assert_eq!(places, ["Test.as:3)", "Test.as:6)", "Test.as:10)"], "{error}");
}

#[test]
fn mistakes_have_a_place() {
    let problems = compile(&[source("A.as", "var a = 1;\nbreak;\n"), source("B.as", "class B {\n  var x:int = ;\n}")]);
    let problems = problems.unwrap_err();
    assert_eq!((problems[0].file.as_str(), problems[0].line, problems[0].column), ("B.as", 2, 15));
    let problems = compile(&[source("A.as", "var a = 1;\nbreak;\n")]).unwrap_err();
    assert_eq!(problems[0].to_string(), "A.as:2:1: there is no loop here for 'break' to act on");
    let deep = "(".repeat(100_000);
    assert!(compile(&[source("A.as", &deep)]).unwrap_err()[0].message.contains("nested too deeply"));
}
