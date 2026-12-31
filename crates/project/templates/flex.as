package mx.core {
    import flash.display.Bitmap;
    import flash.display.BitmapData;
    import flash.media.Sound;
    import flash.text.Font;
    import flash.utils.ByteArray;

    public class BitmapAsset extends Bitmap {
        public function BitmapAsset(data:BitmapData = null, pixelSnapping:String = "auto", smoothing:Boolean = false) {
            super(data, pixelSnapping, smoothing);
        }
    }

    public class ByteArrayAsset extends ByteArray {}

    public class SoundAsset extends Sound {}

    public class FontAsset extends Font {}
}
