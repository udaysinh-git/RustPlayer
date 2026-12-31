package {
	import flash.display.Sprite;

	/** Works like the physics of many games: a chain of boxes on hinges. */
	public class Physics extends Sprite {
		private var bodies:Array = [];
		private var hinges:Array = [];
		private var hits:int = 0;

		public function Physics() {
			for (var i:int = 0; i < 24; i++) {
				var body:Body = new Body(i * 1.5, 0, 0.75, 0.25, i == 0 ? 0 : 1);
				bodies.push(body);
				if (i > 0) {
					hinges.push(new Hinge(bodies[i - 1], body));
				}
			}
			for (var step:int = 0; step < 400; step++) {
				advance(1 / 60);
			}
			var last:Body = bodies[bodies.length - 1];
			trace(last.position.x.toFixed(6), last.position.y.toFixed(6), last.angle.toFixed(6), hits);
		}

		private function advance(dt:Number):void {
			var i:int;
			var body:Body;
			for (i = 0; i < bodies.length; i++) {
				body = bodies[i];
				if (body.invMass > 0) {
					body.velocity.y += 10 * dt;
				}
			}
			for (var turn:int = 0; turn < 10; turn++) {
				for each (var hinge:Hinge in hinges) {
					hinge.solveVelocity(dt);
				}
			}
			for (i = 0; i < bodies.length; i++) {
				body = bodies[i];
				body.move(dt);
				body.synchronize();
			}
			for (i = 2; i < bodies.length; i++) {
				if (separation(bodies[i - 2], bodies[i]) < 0) {
					hits++;
				}
			}
		}

		private function separation(a:Body, b:Body):Number {
			var best:Number = -Number.MAX_VALUE;
			for (var i:int = 0; i < a.corners.length; i++) {
				var s:Number = edge(a, i, b);
				if (s > best) {
					best = s;
				}
			}
			return best;
		}

		private function edge(a:Body, index:int, b:Body):Number {
			var normal:Vec = Calc.mulMV(a.turn, a.normals[index]);
			var from:Vec = Calc.mulX(a, a.corners[index]);
			var least:Number = Number.MAX_VALUE;
			var corners:Array = b.corners;
			var count:int = corners.length;
			var tMat:Mat = b.turn;
			for (var i:int = 0; i < count; i++) {
				var v:Vec = corners[i];
				var x:Number = b.position.x + (tMat.col1.x * v.x + tMat.col2.x * v.y);
				var y:Number = b.position.y + (tMat.col1.y * v.x + tMat.col2.y * v.y);
				var s:Number = (x - from.x) * normal.x + (y - from.y) * normal.y;
				if (s < least) {
					least = s;
				}
			}
			return least;
		}
	}
}

class Vec {
	public var x:Number;
	public var y:Number;

	public function Vec(x:Number = 0, y:Number = 0) {
		this.x = x;
		this.y = y;
	}

	public function set(x_:Number, y_:Number):void {
		x = x_;
		y = y_;
	}

	public function setV(v:Vec):void {
		x = v.x;
		y = v.y;
	}
}

class Mat {
	public var col1:Vec = new Vec(1, 0);
	public var col2:Vec = new Vec(0, 1);

	public function set(angle:Number):void {
		var c:Number = Math.cos(angle);
		var s:Number = Math.sin(angle);
		col1.x = c;
		col2.x = -s;
		col1.y = s;
		col2.y = c;
	}

	public function solve(out:Vec, bX:Number, bY:Number):Vec {
		var a11:Number = col1.x;
		var a12:Number = col2.x;
		var a21:Number = col1.y;
		var a22:Number = col2.y;
		var det:Number = a11 * a22 - a12 * a21;
		det = 1.0 / det;
		out.x = det * (a22 * bX - a12 * bY);
		out.y = det * (a11 * bY - a21 * bX);
		return out;
	}
}

class Calc {
	public static function mulMV(a:Mat, v:Vec):Vec {
		return new Vec(a.col1.x * v.x + a.col2.x * v.y, a.col1.y * v.x + a.col2.y * v.y);
	}

	public static function mulX(body:Body, v:Vec):Vec {
		var a:Vec = mulMV(body.turn, v);
		a.x += body.position.x;
		a.y += body.position.y;
		return a;
	}
}

class Body {
	public var position:Vec;
	public var velocity:Vec = new Vec();
	public var turn:Mat = new Mat();
	public var angle:Number = 0;
	public var spin:Number = 0;
	public var invMass:Number;
	public var invI:Number;
	public var corners:Array;
	public var normals:Array;

	public function Body(x:Number, y:Number, w:Number, h:Number, invMass:Number) {
		position = new Vec(x, y);
		this.invMass = invMass;
		invI = invMass * 3 / (w * w + h * h);
		corners = [new Vec(-w, -h), new Vec(w, -h), new Vec(w, h), new Vec(-w, h)];
		normals = [new Vec(0, -1), new Vec(1, 0), new Vec(0, 1), new Vec(-1, 0)];
	}

	public function getPosition():Vec {
		return position;
	}

	public function move(dt:Number):void {
		position.x += dt * velocity.x;
		position.y += dt * velocity.y;
		angle += dt * spin;
	}

	public function synchronize():void {
		turn.set(angle);
	}
}

class Hinge {
	private var a:Body;
	private var b:Body;
	private var anchorA:Vec = new Vec(0.75, 0);
	private var anchorB:Vec = new Vec(-0.75, 0);
	private var k:Mat = new Mat();
	private var push:Vec = new Vec();
	private var total:Vec = new Vec();

	public function Hinge(a:Body, b:Body) {
		this.a = a;
		this.b = b;
	}

	public function solveVelocity(dt:Number):void {
		var b1:Body = a;
		var b2:Body = b;
		var tMat:Mat = b1.turn;
		var r1X:Number = tMat.col1.x * anchorA.x + tMat.col2.x * anchorA.y;
		var r1Y:Number = tMat.col1.y * anchorA.x + tMat.col2.y * anchorA.y;
		tMat = b2.turn;
		var r2X:Number = tMat.col1.x * anchorB.x + tMat.col2.x * anchorB.y;
		var r2Y:Number = tMat.col1.y * anchorB.x + tMat.col2.y * anchorB.y;
		var m1:Number = b1.invMass;
		var m2:Number = b2.invMass;
		var i1:Number = b1.invI;
		var i2:Number = b2.invI;
		k.col1.set(m1 + m2 + i1 * r1Y * r1Y + i2 * r2Y * r2Y, -i1 * r1X * r1Y - i2 * r2X * r2Y);
		k.col2.set(k.col1.y, m1 + m2 + i1 * r1X * r1X + i2 * r2X * r2X);
		var p1:Vec = b1.getPosition();
		var p2:Vec = b2.getPosition();
		var gapX:Number = p2.x + r2X - p1.x - r1X;
		var gapY:Number = p2.y + r2Y - p1.y - r1Y;
		var v1:Vec = b1.velocity;
		var v2:Vec = b2.velocity;
		var cX:Number = v2.x - b2.spin * r2Y - v1.x + b1.spin * r1Y + gapX * 0.2 / dt;
		var cY:Number = v2.y + b2.spin * r2X - v1.y - b1.spin * r1X + gapY * 0.2 / dt;
		k.solve(push, -cX, -cY);
		total.x += push.x;
		total.y += push.y;
		v1.x -= m1 * push.x;
		v1.y -= m1 * push.y;
		b1.spin -= i1 * (r1X * push.y - r1Y * push.x);
		v2.x += m2 * push.x;
		v2.y += m2 * push.y;
		b2.spin += i2 * (r2X * push.y - r2Y * push.x);
	}
}
