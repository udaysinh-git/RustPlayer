package {
    import flash.display.Bitmap;
    import flash.display.Shape;
    import flash.display.Sprite;
    import flash.events.Event;
    import flash.events.KeyboardEvent;
    import flash.text.TextField;
    import flash.text.TextFormat;
    import flash.ui.Keyboard;

    /** Move with the arrow keys and stay away from the falling blocks. */
    [SWF(width="480", height="360", frameRate="30", backgroundColor="#10182B")]
    public class Dodge extends Sprite {
        [Embed(source="assets/ship.png")]
        private static const ShipPicture:Class;
        [Embed(source="assets/hit.wav")]
        private static const HitSound:Class;
        private static const SPEED:Number = 7;

        private var player:Sprite = new Sprite();
        private var blocks:Vector.<Shape> = new Vector.<Shape>();
        private var keys:Object = {};
        private var label:TextField = new TextField();
        private var frames:int = 0;
        private var playing:Boolean;

        public function Dodge() {
            label.defaultTextFormat = new TextFormat("_sans", 18, 0xFFFFFF);
            label.width = 460;
            label.x = label.y = 10;
            label.selectable = false;
            // The picture is twice as large as it looks, so it stays sharp in a larger window.
            var ship:Bitmap = new ShipPicture();
            ship.smoothing = true;
            ship.scaleX = ship.scaleY = 0.5;
            ship.x = -ship.width / 2;
            ship.y = -ship.height / 2;
            player.addChild(ship);
            addChild(player);
            addChild(label);
            stage.addEventListener(KeyboardEvent.KEY_DOWN, function(e:KeyboardEvent):void {
                keys[e.keyCode] = true;
                if (!playing && e.keyCode == Keyboard.SPACE) start();
            });
            stage.addEventListener(KeyboardEvent.KEY_UP, function(e:KeyboardEvent):void {
                delete keys[e.keyCode];
            });
            addEventListener(Event.ENTER_FRAME, onFrame);
            start();
        }

        private static function box(size:Number, color:uint):Shape {
            var shape:Shape = new Shape();
            shape.graphics.beginFill(color);
            shape.graphics.drawRoundRect(-size / 2, -size / 2, size, size, 8);
            shape.graphics.endFill();
            return shape;
        }

        private function start():void {
            for each (var block:Shape in blocks) removeChild(block);
            blocks.length = 0;
            frames = 0;
            player.x = stage.stageWidth / 2;
            player.y = stage.stageHeight - 40;
            playing = true;
        }

        private function onFrame(e:Event):void {
            if (!playing) return;
            frames++;
            var direction:int = int(Boolean(keys[Keyboard.RIGHT])) - int(Boolean(keys[Keyboard.LEFT]));
            player.x = Math.max(12, Math.min(stage.stageWidth - 12, player.x + direction * SPEED));
            player.rotation = direction * 12;

            if (frames % 12 == 0) {
                var block:Shape = box(16 + Math.random() * 30, 0xFF6B57);
                block.x = Math.random() * stage.stageWidth;
                block.y = -30;
                blocks.push(addChildAt(block, 0) as Shape);
            }
            for (var i:int = blocks.length - 1; i >= 0; i--) {
                var falling:Shape = blocks[i];
                falling.y += 4 + frames / 300;
                falling.rotation += 3;
                if (falling.y > stage.stageHeight + 40) {
                    removeChild(falling);
                    blocks.splice(i, 1);
                } else if (falling.hitTestPoint(player.x, player.y, true)) {
                    playing = false;
                    new HitSound().play();
                }
            }
            label.text = playing ? "Time: " + int(frames / 30) : "Hit after " + int(frames / 30) + " seconds. Press space.";
        }
    }
}
