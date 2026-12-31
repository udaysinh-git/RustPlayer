package {
	import flash.display.Shape;
	import flash.display.Sprite;

	/** Many shapes with curves. */
	[SWF(width="1700", height="1000")]
	public class Shapes extends Sprite {
		public function Shapes() {
			for (var i:int = 0; i < 1500; i++) {
				var shape:Shape = new Shape();
				shape.graphics.beginFill(i * 7919 & 0xFFFFFF, i % 3 ? 1 : 0.5);
				var size:Number = 20 + i * 37 % 200;
				shape.graphics.moveTo(size, 0);
				for (var n:int = 1; n <= 60; n++) {
					var far:Number = n % 2 ? size * 0.8 : size;
					var a:Number = n * Math.PI / 30;
					var b:Number = a - Math.PI / 60;
					shape.graphics.curveTo(Math.cos(b) * size, Math.sin(b) * size, Math.cos(a) * far, Math.sin(a) * far);
				}
				shape.graphics.endFill();
				shape.x = i * 613 % 1700;
				shape.y = i * 389 % 1000;
				addChild(shape);
			}
		}
	}
}
