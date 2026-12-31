package {
    import flash.display.Sprite;
    import flash.events.Event;

    [SWF(width="640", height="480", frameRate="30", backgroundColor="#FFFFFF")]
    public class Main extends Sprite {
        private var ball:Sprite = new Sprite();

        public function Main() {
            ball.graphics.beginFill(0x2F6BFF);
            ball.graphics.drawCircle(0, 0, 30);
            ball.graphics.endFill();
            ball.x = stage.stageWidth / 2;
            ball.y = stage.stageHeight / 2;
            addChild(ball);
            addEventListener(Event.ENTER_FRAME, onFrame);
            trace("The game has started");
        }

        /** Runs once for every frame. */
        private function onFrame(event:Event):void {
            ball.x += (mouseX - ball.x) / 8;
            ball.y += (mouseY - ball.y) / 8;
        }
    }
}
