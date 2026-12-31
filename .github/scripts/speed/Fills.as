package {
	import flash.display.BitmapData;
	import flash.display.GradientType;
	import flash.display.Shape;
	import flash.display.Sprite;
	import flash.geom.Matrix;

	/** Large pictures and gradients, one over the other. */
	[SWF(width="1700", height="1000")]
	public class Fills extends Sprite {
		public function Fills() {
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
		}
	}
}
