package {
	import flash.display.BitmapData;
	import flash.display.GradientType;
	import flash.display.Shape;
	import flash.display.Sprite;
	import flash.geom.Matrix;

	/** A busy menu: large pictures and gradients, and many shapes with curves. */
	[SWF(width="1700", height="1000")]
	public class Shapes extends Sprite {
		public function Shapes() {
			var picture:BitmapData = new BitmapData(300, 200, false, 0);
			picture.noise(1);
			var i:int;
			for (i = 0; i < 30; i++) {
				var back:Shape = new Shape();
				if (i % 2) {
					var fit:Matrix = new Matrix(5.7, 0.1 * i, 0, 5.1, i, 0);
					back.graphics.beginBitmapFill(picture, fit, true, true);
				} else {
					var place:Matrix = new Matrix();
					place.createGradientBox(1700, 1000, i);
					var kind:String = i % 4 ? GradientType.LINEAR : GradientType.RADIAL;
					back.graphics.beginGradientFill(kind, [0x203050, 0xA0C0FF], [0.6, 0.9], [0, 255], place);
				}
				back.graphics.drawRect(0, 0, 1700, 1000);
				addChild(back);
			}
			for (i = 0; i < 1500; i++) {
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
