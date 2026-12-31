//! Bitmap and BitmapData.

use std::rc::Rc;
use std::sync::{Arc, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use rp_avm2::builtins::{arg, array, bytes, int_arg, nothing, number_arg, text_arg};
use rp_avm2::{Kind as Type, Native, Res, Value, Vm};
use rp_swf::ColorTransform;
use tiny_skia::{IntSize, Mask, Pixmap, PixmapMut, PixmapPaint, Transform};

use crate::geom::{self, make, read_color, read_matrix};
use crate::stage::{self, Kind, host, node_of, player};

/// Pixels that several objects can share. Stored with colours multiplied by
/// alpha, as Flash does.
pub struct Surface {
    /// Copied before a change if the last scene still needs it.
    pub pixels: Arc<Pixmap>,
    pub transparent: bool,
    pub disposed: bool,
}

pub type Picture = Arc<Shared>;

pub struct Shared(RwLock<Surface>);

impl Shared {
    fn with(surface: Surface) -> Picture {
        Arc::new(Self(RwLock::new(surface)))
    }

    pub fn borrow(&self) -> RwLockReadGuard<'_, Surface> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn borrow_mut(&self) -> RwLockWriteGuard<'_, Surface> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The pixels of a bitmap at one moment, to draw with one colour transform.
pub struct Look {
    pub pixels: Arc<Pixmap>,
    pub tinted: OnceLock<Pixmap>,
}

impl Look {
    pub fn new(surface: &Surface) -> Self {
        Self { pixels: surface.pixels.clone(), tinted: OnceLock::new() }
    }

    /// The pixels and the opacity to draw them with. Always pass the same colour.
    pub fn tinted(&self, color: ColorTransform) -> (&Pixmap, f32) {
        if color.multiply[..3] == [1.0; 3] && color.add == [0.0; 4] {
            return (self.pixels.as_ref(), color.multiply[3].clamp(0.0, 1.0));
        }
        (self.tinted.get_or_init(|| tint(&self.pixels, color)), 1.0)
    }
}

pub type Rgba = [u8; 4];

impl Surface {
    pub fn from_image(image: rp_swf::Image) -> Option<Picture> {
        let size = IntSize::from_wh(image.width as u32, image.height as u32)?;
        let transparent = image.pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
        let pixels = Arc::new(Pixmap::from_vec(image.pixels, size)?);
        Some(Shared::with(Self { pixels, transparent, disposed: false }))
    }

    fn blank(width: u32, height: u32, transparent: bool, color: Rgba) -> Option<Self> {
        let mut pixels = Pixmap::new(width, height)?;
        pixels.data_mut().as_chunks_mut::<4>().0.fill(color);
        Some(Self { pixels: Arc::new(pixels), transparent, disposed: false })
    }

    fn data_mut(&mut self) -> &mut [u8] {
        Arc::make_mut(&mut self.pixels).data_mut()
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        let (w, h) = (self.pixels.width() as i32, self.pixels.height() as i32);
        (x >= 0 && y >= 0 && x < w && y < h).then(|| (y * w + x) as usize)
    }

    fn get(&self, x: i32, y: i32) -> Rgba {
        self.at(x, y).map_or([0; 4], |at| self.pixels.data().as_chunks::<4>().0[at])
    }

    fn set(&mut self, x: i32, y: i32, mut color: Rgba) {
        if !self.transparent {
            color[3] = 255;
        }
        if let Some(at) = self.at(x, y) {
            self.data_mut().as_chunks_mut::<4>().0[at] = color;
        }
    }

    /// The part of a rectangle that is inside: left, top, right, bottom.
    fn clip(&self, rect: [i32; 4]) -> [i32; 4] {
        let (w, h) = (self.pixels.width() as i32, self.pixels.height() as i32);
        let [x, y, width, height] = rect;
        [
            x.clamp(0, w),
            y.clamp(0, h),
            x.saturating_add(width).clamp(0, w),
            y.saturating_add(height).clamp(0, h),
        ]
    }
}

/// 0xAARRGGBB to stored form.
fn premultiply(argb: u32) -> Rgba {
    let [a, r, g, b] = argb.to_be_bytes();
    let part = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
    [part(r), part(g), part(b), a]
}

fn unmultiply([r, g, b, a]: Rgba) -> u32 {
    if a == 0 {
        return 0;
    }
    let part = |c: u8| ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
    u32::from_be_bytes([a, part(r), part(g), part(b)])
}

/// A pixel with room above each channel, so that one multiplication does all
/// four of them.
#[derive(Clone, Copy)]
pub struct Wide(u64);

impl Wide {
    const LOW: u64 = 0x00FF_00FF_00FF_00FF;
    const HALF: u64 = 0x0080_0080_0080_0080;
    const ONE: u64 = 0x0001_0001_0001_0001;

    #[inline(always)]
    pub fn new(pixel: Rgba) -> Self {
        let n = u32::from_le_bytes(pixel) as u64;
        let n = (n | n << 16) & 0x0000_FFFF_0000_FFFF;
        Self((n | n << 8) & Self::LOW)
    }

    #[inline(always)]
    pub fn pixel(self) -> Rgba {
        let n = (self.0 | self.0 >> 8) & 0x0000_FFFF_0000_FFFF;
        ((n | n >> 16) as u32).to_le_bytes()
    }

    #[inline(always)]
    pub fn alpha(self) -> u32 {
        (self.0 >> 48) as u32
    }

    /// `part` out of 255 of it.
    #[inline(always)]
    pub fn share(self, part: u32) -> Self {
        let n = self.0 * part as u64 + Self::HALF;
        Self((n + (n >> 8 & Self::LOW)) >> 8 & Self::LOW)
    }

    /// Mixes two colours: `part` of 256 of the second.
    #[inline(always)]
    pub fn mix(self, other: Self, part: u32) -> Self {
        Self((self.0 * (256 - part as u64) + other.0 * part as u64 + Self::HALF) >> 8 & Self::LOW)
    }

    #[inline(always)]
    pub fn over(self, below: Self) -> Self {
        let n = self.0 + below.share(255 - self.alpha()).0;
        // Colours brighter than their alpha allows could add up to too much.
        Self((n | ((n >> 8 & Self::ONE) * 255)) & Self::LOW)
    }
}

#[inline(always)]
pub fn over(below: Rgba, above: Rgba) -> Rgba {
    Wide::new(above).over(Wide::new(below)).pixel()
}

fn recolor(pixel: Rgba, color: ColorTransform) -> Rgba {
    let [a, r, g, b] = unmultiply(pixel).to_be_bytes();
    let part = |value: u8, i: usize| {
        (value as f32 * color.multiply[i] + color.add[i] * 255.0).clamp(0.0, 255.0) as u8
    };
    premultiply(u32::from_be_bytes([part(a, 3), part(r, 0), part(g, 1), part(b, 2)]))
}

/// A copy with a colour transform applied.
pub fn tint(pixels: &Pixmap, color: ColorTransform) -> Pixmap {
    let mut copy = pixels.clone();
    for pixel in copy.data_mut().as_chunks_mut::<4>().0 {
        *pixel = recolor(*pixel, color);
    }
    copy
}

/// Where the pixels of one row or column of the canvas are in a picture: two
/// neighbours, and how much of the second one to use out of 256.
struct Line {
    from: usize,
    places: Vec<(usize, usize, u32)>,
}

impl Line {
    fn new(length: u32, size: u32, scale: f32, start: f32, smooth: bool) -> Self {
        let at = |n: u32| (n as f32 + 0.5 - start) / scale;
        // Look no further than one pixel around where it should be.
        let ends = [start, start + size as f32 * scale];
        let near = (ends[0].min(ends[1]) - 1.0).max(0.0) as u32..((ends[0].max(ends[1]) + 2.0).max(0.0) as u32).min(length);
        let mut inside = near.filter(|n| (0.0..size as f32).contains(&at(*n)));
        let from = inside.next();
        let last = size as i32 - 1;
        let place = |n: u32| {
            if !smooth {
                let index = at(n) as usize;
                return (index, index, 0);
            }
            let middle = at(n) - 0.5;
            let index = middle.floor();
            let near = |i: i32| i.clamp(0, last) as usize;
            (near(index as i32), near(index as i32 + 1), ((middle - index) * 256.0) as u32)
        };
        Self { from: from.unwrap_or(0) as usize, places: from.into_iter().chain(inside).map(place).collect() }
    }
}

/// Mixes two colours: `part` of 256 of the second.
#[inline(always)]
pub fn mix(a: Rgba, b: Rgba, part: u32) -> Rgba {
    Wide::new(a).mix(Wide::new(b), part).pixel()
}

/// Draws a picture that is not rotated, which is much faster than the general
/// way. Returns false if this cannot be done.
pub fn blit(
    picture: &Pixmap,
    canvas: &mut PixmapMut,
    place: Transform,
    smooth: bool,
    color: ColorTransform,
    mask: Option<&Mask>,
) -> bool {
    const TINY: f32 = 1e-5;
    if place.kx.abs() > TINY || place.ky.abs() > TINY || place.sx.abs().min(place.sy.abs()) < TINY {
        return false;
    }
    let same_size = |n: f32| (n.abs() - 1.0).abs() < 1e-4;
    let [sx, sy] = [place.sx, place.sy].map(|n| if same_size(n) { n.signum() } else { n });
    let smooth = smooth && !(same_size(sx) && same_size(sy));
    let columns = Line::new(canvas.width(), picture.width(), sx, place.tx, smooth);
    let rows = Line::new(canvas.height(), picture.height(), sy, place.ty, smooth);
    let Some(&(first, ..)) = columns.places.first() else { return true };
    let count = columns.places.len();
    let opacity = (color.multiply[3].clamp(0.0, 1.0) * 255.0).round() as u32;
    let tinted = color.multiply[..3] != [1.0; 3] || color.add != [0.0; 4];
    let plain = !tinted && opacity == 255 && mask.is_none();
    let (wide, canvas_wide) = (picture.width() as usize, canvas.width() as usize);
    let pixels = picture.data().as_chunks::<4>().0;
    let canvas = canvas.data_mut().as_chunks_mut::<4>().0;
    let paint = |out: &mut Rgba, pixel: Rgba| match pixel[3] {
        0 => {}
        255 => *out = pixel,
        _ => *out = over(*out, pixel),
    };
    for (index, &(top, bottom, down)) in rows.places.iter().enumerate() {
        let start = (rows.from + index) * canvas_wide + columns.from;
        let out = &mut canvas[start..start + count];
        let (top, bottom) = (&pixels[top * wide..][..wide], &pixels[bottom * wide..][..wide]);
        if plain && !smooth && sx == 1.0 && first + count <= wide {
            for (out, pixel) in out.iter_mut().zip(&top[first..]) {
                paint(out, *pixel);
            }
            continue;
        }
        let cover = mask.map(|m| &m.data()[start..start + count]);
        for (index, (out, &(left, right, across))) in out.iter_mut().zip(&columns.places).enumerate() {
            let mut pixel = if smooth {
                let above = mix(top[left], top[right], across);
                mix(above, mix(bottom[left], bottom[right], across), down)
            } else {
                top[left]
            };
            if !plain {
                let cover = cover.map_or(255, |c| c[index] as u32);
                if cover == 0 {
                    continue;
                }
                let mut share = cover;
                if tinted {
                    pixel = recolor(pixel, color);
                } else {
                    share = (share * opacity + 127) / 255;
                }
                pixel = pixel.map(|n| ((n as u32 * share + 127) / 255) as u8);
            }
            paint(out, pixel);
        }
    }
    true
}

pub fn picture_of(vm: &Vm, value: &Value) -> Option<Picture> {
    match &vm.get(value.object()?).native {
        Native::Shared(data) => data.downcast_ref::<Picture>().cloned(),
        _ => None,
    }
}

/// The pixels behind a BitmapData, or an error if it was disposed of.
fn own(vm: &mut Vm, value: &Value) -> Res<Picture> {
    match picture_of(vm, value) {
        Some(picture) if !picture.borrow().disposed => Ok(picture),
        Some(_) => Err(vm.error("ArgumentError", 2015, "Invalid BitmapData.")),
        None => Err(vm.type_error(2007, "Parameter bitmapData must be non-null.")),
    }
}

pub fn wrap(vm: &mut Vm, picture: Picture) -> Value {
    let class = vm.native_class("BitmapData");
    Value::Object(vm.alloc_with(class, Native::Shared(Rc::new(picture))))
}

fn rect_arg(vm: &mut Vm, value: &Value, name: &str) -> Res<[i32; 4]> {
    if value.is_nothing() {
        return Err(vm.type_error(2007, &format!("Parameter {name} must be non-null.")));
    }
    Ok(geom::fields::<4>(vm, value).map(|n| n as i32))
}

fn color_arg(vm: &mut Vm, args: &[Value], at: usize, default: u32) -> Res<u32> {
    Ok(int_arg(vm, args, at, default as i32)? as u32)
}

fn init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let Value::Object(object) = this else { return Ok(Value::Undefined) };
    let class = vm.get(*object).vt.class;
    if let Some((library, id)) = stage::symbol_of(vm, class)
        && let Some(source) = host(vm).libraries[library].clone().picture(id)
    {
        let source = source.borrow();
        let copy = Surface {
            pixels: source.pixels.clone(),
            transparent: source.transparent,
            disposed: false,
        };
        vm.get_mut(*object).native = Native::Shared(Rc::new(Shared::with(copy)));
        return Ok(Value::Undefined);
    }
    let (width, height) = (int_arg(vm, args, 0, 0)?, int_arg(vm, args, 1, 0)?);
    let transparent = args.get(2).is_none_or(Value::to_bool);
    let color = color_arg(vm, args, 3, 0xFFFF_FFFF)?;
    let color = if transparent { color } else { color | 0xFF00_0000 };
    let small = (1..=8191).contains(&width) && (1..=8191).contains(&height);
    let surface = if small && width * height <= 0xFF_FFFF {
        Surface::blank(width as u32, height as u32, transparent, premultiply(color))
    } else {
        None
    };
    let Some(surface) = surface else {
        return Err(vm.error("ArgumentError", 2015, "Invalid BitmapData."));
    };
    vm.get_mut(*object).native = Native::Shared(Rc::new(Shared::with(surface)));
    Ok(Value::Undefined)
}

fn copy_pixels(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let target = own(vm, this)?;
    let source = own(vm, &arg(args, 0))?;
    let rect = rect_arg(vm, &arg(args, 1), "sourceRect")?;
    if arg(args, 2).is_nothing() {
        return Err(vm.type_error(2007, "Parameter destPoint must be non-null."));
    }
    let [dx, dy] = geom::fields::<2>(vm, &arg(args, 2)).map(|n| n as i32);
    let alpha = picture_of(vm, &arg(args, 3));
    let [ax, ay] = geom::fields::<2>(vm, &arg(args, 4)).map(|n| n as i32);
    let merge = arg(args, 5).to_bool();
    // Copying within one bitmap needs the old contents throughout.
    let copy;
    let borrowed;
    let from: &Surface = if Arc::ptr_eq(&target, &source) {
        let old = source.borrow();
        copy = Surface { pixels: old.pixels.clone(), transparent: old.transparent, disposed: false };
        &copy
    } else {
        borrowed = source.borrow();
        &borrowed
    };
    let alpha_copy = alpha.map(|a| a.borrow().pixels.clone());
    let alpha_at = |x: i32, y: i32| {
        alpha_copy.as_ref().map(|p| {
            let inside = x >= 0 && y >= 0 && x < p.width() as i32 && y < p.height() as i32;
            if inside { p.data()[(y * p.width() as i32 + x) as usize * 4 + 3] } else { 0 }
        })
    };
    let mut to = target.borrow_mut();
    let [left, top, right, bottom] = from.clip(rect);
    // Rows without any blending can be copied whole.
    let plain = alpha_copy.is_none() && (!merge || !from.transparent) && to.transparent >= from.transparent;
    for y in top..bottom {
        let ty = dy.saturating_add(y - rect[1]);
        if ty < 0 || ty >= to.pixels.height() as i32 {
            continue;
        }
        let first = left.max(rect[0].saturating_sub(dx));
        let shift = dx.saturating_sub(rect[0]);
        let last = right.min((to.pixels.width() as i32).saturating_sub(shift));
        if first >= last {
            continue;
        }
        if plain {
            let start = (y * from.pixels.width() as i32 + first) as usize * 4;
            let place = (ty * to.pixels.width() as i32 + first + shift) as usize * 4;
            let length = (last - first) as usize * 4;
            to.data_mut()[place..place + length]
                .copy_from_slice(&from.pixels.data()[start..start + length]);
            continue;
        }
        for x in first..last {
            let mut pixel = from.get(x, y);
            if let Some(alpha) = alpha_at(x - rect[0] + ax, y - rect[1] + ay) {
                pixel = pixel.map(|c| (c as u32 * alpha as u32 / 255) as u8);
            }
            let tx = x + shift;
            let pixel = if merge || !to.transparent { over(to.get(tx, ty), pixel) } else { pixel };
            to.set(tx, ty, pixel);
        }
    }
    Ok(Value::Undefined)
}

fn draw(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let target = own(vm, this)?;
    let source = arg(args, 0);
    let matrix = match arg(args, 1) {
        Value::Object(o) => read_matrix(vm, &Value::Object(o)),
        _ => Default::default(),
    };
    let color = match arg(args, 2) {
        Value::Object(o) => read_color(vm, &Value::Object(o)),
        _ => ColorTransform::default(),
    };
    let blend = match arg(args, 3) {
        Value::Str(name) => crate::filters::blend_mode(&name),
        _ => Default::default(),
    };
    let clip = arg(args, 4);
    let smooth = arg(args, 5).to_bool();
    let picture = picture_of(vm, &source);
    let node = if picture.is_none() { node_of(vm, &source) } else { None };
    if picture.is_none() && node.is_none() {
        return Err(vm.type_error(2007, "Parameter source must be non-null."));
    }
    let (width, height) = {
        let target = target.borrow();
        (target.pixels.width(), target.pixels.height())
    };
    let Some(mut layer) = Pixmap::new(width, height) else { return Ok(Value::Undefined) };
    let to_pixels = Transform::from_row(
        matrix.a,
        matrix.b,
        matrix.c,
        matrix.d,
        matrix.tx / 20.0,
        matrix.ty / 20.0,
    );
    if let Some(picture) = picture {
        let source = picture.borrow();
        if source.disposed {
            return Err(vm.error("ArgumentError", 2015, "Invalid BitmapData."));
        }
        let quality = if smooth {
            tiny_skia::FilterQuality::Bilinear
        } else {
            tiny_skia::FilterQuality::Nearest
        };
        let paint = PixmapPaint { quality, ..PixmapPaint::default() };
        let pixels = if color == ColorTransform::default() {
            source.pixels.clone()
        } else {
            Arc::new(tint(&source.pixels, color))
        };
        layer.draw_pixmap(0, 0, (*pixels).as_ref(), &paint, to_pixels, None);
    } else if let Some(id) = node {
        let view = to_pixels.pre_scale(0.05, 0.05);
        crate::scene::draw_inside(player(vm), id, &mut layer, view, color);
    }
    if !clip.is_nothing() {
        let rect = rect_arg(vm, &clip, "clipRect")?;
        let [left, top, right, bottom] = target.borrow().clip(rect);
        for (index, pixel) in layer.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = ((index as u32 % width) as i32, (index as u32 / width) as i32);
            if x < left || x >= right || y < top || y >= bottom {
                *pixel = [0; 4];
            }
        }
    }
    let paint = PixmapPaint { blend_mode: blend, ..PixmapPaint::default() };
    let mut target = target.borrow_mut();
    Arc::make_mut(&mut target.pixels).draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::identity(), None);
    Ok(Value::Undefined)
}

/// Calls `change` with every pixel of a rectangle.
fn each(
    vm: &mut Vm,
    this: &Value,
    rect: &Value,
    mut change: impl FnMut(Rgba, i32, i32) -> Rgba,
) -> Res<Value> {
    let target = own(vm, this)?;
    let rect = rect_arg(vm, rect, "rect")?;
    let mut target = target.borrow_mut();
    let [left, top, right, bottom] = target.clip(rect);
    for y in top..bottom {
        for x in left..right {
            let pixel = change(target.get(x, y), x, y);
            target.set(x, y, pixel);
        }
    }
    Ok(Value::Undefined)
}

fn read_rect(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Vec<u32>> {
    let source = own(vm, this)?;
    let rect = rect_arg(vm, &arg(args, 0), "rect")?;
    let source = source.borrow();
    let [left, top, right, bottom] = source.clip(rect);
    let rows = (top..bottom).flat_map(|y| (left..right).map(move |x| (x, y)));
    Ok(rows.map(|(x, y)| unmultiply(source.get(x, y))).collect())
}

fn flood_fill(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let target = own(vm, this)?;
    let start = (int_arg(vm, args, 0, 0)?, int_arg(vm, args, 1, 0)?);
    let color = premultiply(color_arg(vm, args, 2, 0)?);
    let mut target = target.borrow_mut();
    let old = target.get(start.0, start.1);
    if target.at(start.0, start.1).is_none() || old == color {
        return Ok(Value::Undefined);
    }
    let mut pending = vec![start];
    while let Some((x, y)) = pending.pop() {
        if target.at(x, y).is_some() && target.get(x, y) == old {
            target.set(x, y, color);
            if target.get(x, y) == old {
                break;
            }
            pending.extend([(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)]);
        }
    }
    Ok(Value::Undefined)
}

fn threshold(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let source = own(vm, &arg(args, 0))?;
    let rect = rect_arg(vm, &arg(args, 1), "sourceRect")?;
    let [dx, dy] = geom::fields::<2>(vm, &arg(args, 2)).map(|n| n as i32);
    let operation = text_arg(vm, args, 3)?;
    let limit = color_arg(vm, args, 4, 0)?;
    let color = premultiply(color_arg(vm, args, 5, 0)?);
    let mask = color_arg(vm, args, 6, 0xFFFF_FFFF)?;
    let copy = arg(args, 7).to_bool();
    let target = own(vm, this)?;
    let from = source.borrow().pixels.clone();
    let from = Surface { pixels: from, transparent: true, disposed: false };
    let mut to = target.borrow_mut();
    let [left, top, right, bottom] = from.clip(rect);
    let mut count = 0u32;
    for y in top..bottom {
        for x in left..right {
            let pixel = from.get(x, y);
            let (a, b) = (unmultiply(pixel) & mask, limit & mask);
            let hit = match &*operation {
                "<" => a < b,
                "<=" => a <= b,
                ">" => a > b,
                ">=" => a >= b,
                "==" => a == b,
                "!=" => a != b,
                _ => false,
            };
            let (tx, ty) = (x - rect[0] + dx, y - rect[1] + dy);
            if hit {
                to.set(tx, ty, color);
                count += 1;
            } else if copy {
                to.set(tx, ty, pixel);
            }
        }
    }
    Ok(count.into())
}

fn color_bounds(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let source = own(vm, this)?;
    let (mask, color) = (color_arg(vm, args, 0, 0)?, color_arg(vm, args, 1, 0)?);
    let find = args.get(2).is_none_or(Value::to_bool);
    let source = source.borrow();
    let mut found: Option<[i32; 4]> = None;
    for y in 0..source.pixels.height() as i32 {
        for x in 0..source.pixels.width() as i32 {
            if (unmultiply(source.get(x, y)) & mask == color) == find {
                let [l, t, r, b] = found.unwrap_or([x, y, x, y]);
                found = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
            }
        }
    }
    let [l, t, r, b] = found.unwrap_or([0, 0, -1, -1]);
    Ok(make(vm, "Rectangle", &[l, t, r - l + 1, b - t + 1].map(f64::from)))
}

/// Position of an object given to hitTest, if it is a point.
fn hit_test(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let first = own(vm, this)?;
    let [x, y] = geom::fields::<2>(vm, &arg(args, 0)).map(|n| n as i32);
    let limit = int_arg(vm, args, 1, 0)?.clamp(0, 255) as u8;
    let other = arg(args, 2);
    let first = first.borrow();
    let solid = |s: &Surface, x: i32, y: i32, limit: u8| {
        s.at(x, y).is_some() && s.get(x, y)[3] >= limit.max(1)
    };
    let second = picture_of(vm, &other).or_else(|| {
        let id = node_of(vm, &other)?;
        host(vm).node(id).picture.clone()
    });
    if let Some(second) = second {
        let [sx, sy] = geom::fields::<2>(vm, &arg(args, 3)).map(|n| n as i32);
        let other_limit = int_arg(vm, args, 4, 1)?.clamp(0, 255) as u8;
        let second = second.borrow();
        for py in 0..second.pixels.height() as i32 {
            for px in 0..second.pixels.width() as i32 {
                if solid(&second, px, py, other_limit)
                    && solid(&first, px + sx - x, py + sy - y, limit)
                {
                    return Ok(true.into());
                }
            }
        }
        return Ok(false.into());
    }
    if vm.is_native(&other, "Rectangle") {
        let [rx, ry, w, h] = rect_arg(vm, &other, "secondObject")?;
        let [l, t, r, b] = first.clip([rx - x, ry - y, w, h]);
        let hit = (t..b).any(|py| (l..r).any(|px| solid(&first, px, py, limit)));
        return Ok(hit.into());
    }
    let [px, py] = geom::fields::<2>(vm, &other).map(|n| n as i32);
    Ok(solid(&first, px - x, py - y, limit).into())
}

fn copy_channel(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let source = own(vm, &arg(args, 0))?;
    let rect = rect_arg(vm, &arg(args, 1), "sourceRect")?;
    let [dx, dy] = geom::fields::<2>(vm, &arg(args, 2)).map(|n| n as i32);
    let shift = |channel: i32| match channel {
        1 => Some(16),
        2 => Some(8),
        4 => Some(0),
        8 => Some(24),
        _ => None,
    };
    let (from, to) = (shift(int_arg(vm, args, 3, 0)?), shift(int_arg(vm, args, 4, 0)?));
    let (Some(from), Some(to)) = (from, to) else { return Ok(Value::Undefined) };
    let target = own(vm, this)?;
    let copy = source.borrow().pixels.clone();
    let source = Surface { pixels: copy, transparent: true, disposed: false };
    let mut target = target.borrow_mut();
    let [left, top, right, bottom] = source.clip(rect);
    for y in top..bottom {
        for x in left..right {
            let value = unmultiply(source.get(x, y)) >> from & 0xFF;
            let (tx, ty) = (x - rect[0] + dx, y - rect[1] + dy);
            let old = unmultiply(target.get(tx, ty));
            target.set(tx, ty, premultiply(old & !(0xFF << to) | value << to));
        }
    }
    Ok(Value::Undefined)
}

/// Small repeatable random number generator.
fn next_random(seed: &mut u32) -> u32 {
    *seed = (*seed as u64 * 16807 % 2_147_483_647) as u32;
    *seed
}

fn noise(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut seed = int_arg(vm, args, 0, 0)?.unsigned_abs().max(1);
    let low = int_arg(vm, args, 1, 0)?.clamp(0, 255) as u32;
    let high = int_arg(vm, args, 2, 255)?.clamp(low as i32, 255) as u32;
    let channels = int_arg(vm, args, 3, 7)?;
    let gray = arg(args, 4).to_bool();
    let target = own(vm, this)?;
    let mut target = target.borrow_mut();
    for pixel in target.data_mut().as_chunks_mut::<4>().0 {
        let mut next = || low + next_random(&mut seed) % (high - low + 1);
        let color = if gray {
            let v = next();
            0xFF00_0000 | v << 16 | v << 8 | v
        } else {
            let mut part = |bit: i32| if channels & bit != 0 { next() } else { 0 };
            let (r, g, b) = (part(1), part(2), part(4));
            let a = if channels & 8 != 0 { part(8) } else { 255 };
            a << 24 | r << 16 | g << 8 | b
        };
        *pixel = premultiply(color);
    }
    Ok(Value::Undefined)
}

/// A square of the noise: where it is, and the slopes at its corners.
type Cell = (f64, f64, [(f64, f64); 4]);

fn perlin_noise(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let base = (number_arg(vm, args, 0, 1.0)?, number_arg(vm, args, 1, 1.0)?);
    let octaves = int_arg(vm, args, 2, 1)?.clamp(0, 16);
    let seed = int_arg(vm, args, 3, 0)? as u32;
    let fractal = arg(args, 5).to_bool();
    let channels = int_arg(vm, args, 6, 7)?;
    let gray = arg(args, 7).to_bool();
    let mut offsets = Vec::new();
    for value in array::items(vm, &arg(args, 8)).unwrap_or_default() {
        offsets.push(geom::fields::<2>(vm, &value));
    }
    let gradient = |x: i64, y: i64, salt: u32| {
        let mut h = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
        h = (h ^ salt.wrapping_mul(2_246_822_519) ^ seed).wrapping_mul(3_266_489_917);
        h ^= h >> 15;
        (h as f64 / u32::MAX as f64 * std::f64::consts::TAU).sin_cos()
    };
    let smooth = |known: &mut [Cell], x: f64, y: f64, channel: u32, octave: u32| {
        let (ix, iy) = (x.floor(), y.floor());
        let (fx, fy) = (x - ix, y - iy);
        let cell = &mut known[(channel * 16 + octave) as usize];
        if (cell.0, cell.1) != (ix, iy) {
            let salt = channel * 31 + octave;
            let around = [(0, 0), (1, 0), (0, 1), (1, 1)];
            let corners = around.map(|(dx, dy)| gradient(ix as i64 + dx, iy as i64 + dy, salt));
            *cell = (ix, iy, corners);
        }
        let corner = |dx: usize, dy: usize| {
            let (gx, gy) = cell.2[dx + dy * 2];
            gx * (fx - dx as f64) + gy * (fy - dy as f64)
        };
        let ease = |t: f64| t * t * (3.0 - 2.0 * t);
        let mix = |a: f64, b: f64, t: f64| a + (b - a) * t;
        let top = mix(corner(0, 0), corner(1, 0), ease(fx));
        mix(top, mix(corner(0, 1), corner(1, 1), ease(fx)), ease(fy))
    };
    let target = own(vm, this)?;
    let mut target = target.borrow_mut();
    let (width, height) = (target.pixels.width() as usize, target.pixels.height() as usize);
    let transparent = target.transparent;
    let paint = |from: usize, pixels: &mut [Rgba]| {
        // Neighbouring pixels mostly share the same four corners.
        let mut known = vec![(f64::NAN, f64::NAN, [(0.0, 0.0); 4]); 4 * 16];
        for (index, pixel) in pixels.iter_mut().enumerate() {
            let (x, y) = (index % width, from + index / width);
            let mut value = |channel: u32| {
                let mut sum = 0.0;
                let (mut scale, mut weight) = (1.0, 1.0);
                for octave in 0..octaves {
                    let [ox, oy] = offsets.get(octave as usize).copied().unwrap_or_default();
                    let n = smooth(
                        &mut known,
                        (x as f64 + ox) * scale / base.0.abs().max(1.0),
                        (y as f64 + oy) * scale / base.1.abs().max(1.0),
                        channel,
                        octave as u32,
                    );
                    sum += if fractal { n } else { n.abs() * 2.0 } * weight;
                    scale *= 2.0;
                    weight /= 2.0;
                }
                let level = if fractal { sum * 0.5 + 0.5 } else { sum };
                (level.clamp(0.0, 1.0) * 255.0) as u32
            };
            let color = if gray {
                let v = value(0);
                0xFF00_0000 | v << 16 | v << 8 | v
            } else {
                let a = if channels & 8 != 0 { value(3) } else { 255 };
                let mut part = |bit: i32, n: u32| if channels & bit != 0 { value(n) } else { 0 };
                a << 24 | part(1, 0) << 16 | part(2, 1) << 8 | part(4, 2)
            };
            *pixel = premultiply(color);
            if !transparent {
                pixel[3] = 255;
            }
        }
    };
    // Large pictures take long enough for the game to stop, so share the work.
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = cores.min(16).min(width * height / 20_000 + 1);
    let rows = height.div_ceil(threads).max(1);
    let pixels = target.data_mut().as_chunks_mut::<4>().0;
    std::thread::scope(|scope| {
        let mut parts = pixels.chunks_mut(width * rows).enumerate();
        let first = parts.next();
        for (index, part) in parts {
            let paint = &paint;
            scope.spawn(move || paint(index * rows, part));
        }
        if let Some((_, part)) = first {
            paint(0, part);
        }
    });
    Ok(Value::Undefined)
}

fn palette_map(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let source = own(vm, &arg(args, 0))?;
    let rect = rect_arg(vm, &arg(args, 1), "sourceRect")?;
    let [dx, dy] = geom::fields::<2>(vm, &arg(args, 2)).map(|n| n as i32);
    let mut tables: [Option<Vec<u32>>; 4] = Default::default();
    for (index, table) in tables.iter_mut().enumerate() {
        if let Some(items) = array::items(vm, &arg(args, 3 + index)) {
            let mut list = Vec::new();
            for item in items {
                list.push(vm.to_i32(&item)? as u32);
            }
            *table = Some(list);
        }
    }
    let target = own(vm, this)?;
    let copy = source.borrow().pixels.clone();
    let source = Surface { pixels: copy, transparent: true, disposed: false };
    let mut target = target.borrow_mut();
    let [left, top, right, bottom] = source.clip(rect);
    for y in top..bottom {
        for x in left..right {
            let argb = unmultiply(source.get(x, y));
            let mut sum = 0u32;
            for (table, shift) in tables.iter().zip([16, 8, 0, 24]) {
                let value = argb >> shift & 0xFF;
                sum = sum.wrapping_add(match table {
                    Some(list) => list.get(value as usize).copied().unwrap_or(0),
                    None => value << shift,
                });
            }
            target.set(x - rect[0] + dx, y - rect[1] + dy, premultiply(sum));
        }
    }
    Ok(Value::Undefined)
}

fn merge(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let source = own(vm, &arg(args, 0))?;
    let rect = rect_arg(vm, &arg(args, 1), "sourceRect")?;
    let [dx, dy] = geom::fields::<2>(vm, &arg(args, 2)).map(|n| n as i32);
    let mut weights = [0u32; 4];
    for (index, weight) in weights.iter_mut().enumerate() {
        *weight = int_arg(vm, args, 3 + index, 0)?.clamp(0, 256) as u32;
    }
    let target = own(vm, this)?;
    let copy = source.borrow().pixels.clone();
    let source = Surface { pixels: copy, transparent: true, disposed: false };
    let mut target = target.borrow_mut();
    let [left, top, right, bottom] = source.clip(rect);
    for y in top..bottom {
        for x in left..right {
            let (tx, ty) = (x - rect[0] + dx, y - rect[1] + dy);
            let new = unmultiply(source.get(x, y));
            let old = unmultiply(target.get(tx, ty));
            let mut result = 0;
            for (weight, shift) in weights.iter().zip([16, 8, 0, 24]) {
                let (n, o) = (new >> shift & 0xFF, old >> shift & 0xFF);
                result |= ((n * weight + o * (256 - weight)) / 256) << shift;
            }
            target.set(tx, ty, premultiply(result));
        }
    }
    Ok(Value::Undefined)
}

fn scroll(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let (dx, dy) = (int_arg(vm, args, 0, 0)?, int_arg(vm, args, 1, 0)?);
    let target = own(vm, this)?;
    let mut target = target.borrow_mut();
    let old = Surface { pixels: target.pixels.clone(), transparent: true, disposed: false };
    for y in 0..old.pixels.height() as i32 {
        for x in 0..old.pixels.width() as i32 {
            let (fx, fy) = (x.saturating_sub(dx), y.saturating_sub(dy));
            if old.at(fx, fy).is_some() {
                target.set(x, y, old.get(fx, fy));
            }
        }
    }
    Ok(Value::Undefined)
}

fn compare(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let (first, second) = (own(vm, this)?, own(vm, &arg(args, 0))?);
    let (first, second) = (first.borrow(), second.borrow());
    if first.pixels.width() != second.pixels.width() {
        return Ok(Value::Int(-3));
    }
    if first.pixels.height() != second.pixels.height() {
        return Ok(Value::Int(-4));
    }
    let mut result = Pixmap::clone(&first.pixels);
    let mut same = true;
    let others = second.pixels.data().as_chunks::<4>().0;
    for (pixel, other) in result.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(others) {
        let (a, b) = (unmultiply(*pixel), unmultiply(*other));
        same &= a == b;
        *pixel = if a & 0xFF_FFFF != b & 0xFF_FFFF {
            let part = |shift: u32| ((a >> shift & 0xFF).wrapping_sub(b >> shift & 0xFF) & 0xFF) << shift;
            premultiply(0xFF00_0000 | part(16) | part(8) | part(0))
        } else if a != b {
            premultiply((a >> 24).wrapping_sub(b >> 24) << 24 | 0xFF_FFFF)
        } else {
            [0; 4]
        };
    }
    if same {
        return Ok(Value::Int(0));
    }
    let surface = Surface { pixels: Arc::new(result), transparent: true, disposed: false };
    Ok(wrap(vm, Shared::with(surface)))
}

pub fn register(vm: &mut Vm) {
    vm.define("flash.display", "BitmapDataChannel", "Object")
        .constant("RED", 1u32)
        .constant("GREEN", 2u32)
        .constant("BLUE", 4u32)
        .constant("ALPHA", 8u32)
        .build();
    vm.define("flash.display", "BitmapData", "Object")
        .init(init)
        .getter("width", |vm, t, _| Ok(own(vm, t)?.borrow().pixels.width().into()))
        .getter("height", |vm, t, _| Ok(own(vm, t)?.borrow().pixels.height().into()))
        .getter("transparent", |vm, t, _| Ok(own(vm, t)?.borrow().transparent.into()))
        .getter("rect", |vm, t, _| {
            let picture = own(vm, t)?;
            let size = [picture.borrow().pixels.width(), picture.borrow().pixels.height()];
            Ok(make(vm, "Rectangle", &[0.0, 0.0, size[0] as f64, size[1] as f64]))
        })
        .method("clone", |vm, t, _| {
            let picture = own(vm, t)?;
            let copy = {
                let old = picture.borrow();
                Surface { pixels: old.pixels.clone(), transparent: old.transparent, disposed: false }
            };
            Ok(wrap(vm, Shared::with(copy)))
        })
        .method("dispose", |vm, t, _| {
            if let Some(picture) = picture_of(vm, t)
                && let Some(small) = Pixmap::new(1, 1)
            {
                let mut surface = picture.borrow_mut();
                surface.disposed = true;
                surface.pixels = Arc::new(small);
            }
            Ok(Value::Undefined)
        })
        .method("getPixel", |vm, t, a| {
            let (x, y) = (int_arg(vm, a, 0, 0)?, int_arg(vm, a, 1, 0)?);
            Ok((unmultiply(own(vm, t)?.borrow().get(x, y)) & 0xFF_FFFF).into())
        })
        .method("getPixel32", |vm, t, a| {
            let (x, y) = (int_arg(vm, a, 0, 0)?, int_arg(vm, a, 1, 0)?);
            Ok(unmultiply(own(vm, t)?.borrow().get(x, y)).into())
        })
        .method("setPixel", |vm, t, a| {
            let (x, y) = (int_arg(vm, a, 0, 0)?, int_arg(vm, a, 1, 0)?);
            let color = color_arg(vm, a, 2, 0)? & 0xFF_FFFF;
            let picture = own(vm, t)?;
            let mut surface = picture.borrow_mut();
            let alpha = surface.get(x, y)[3] as u32;
            surface.set(x, y, premultiply(alpha << 24 | color));
            Ok(Value::Undefined)
        })
        .method("setPixel32", |vm, t, a| {
            let (x, y) = (int_arg(vm, a, 0, 0)?, int_arg(vm, a, 1, 0)?);
            let color = color_arg(vm, a, 2, 0)?;
            let picture = own(vm, t)?;
            let opaque = if picture.borrow().transparent { 0 } else { 0xFF00_0000 };
            picture.borrow_mut().set(x, y, premultiply(color | opaque));
            Ok(Value::Undefined)
        })
        .method("fillRect", |vm, t, a| {
            let color = color_arg(vm, a, 1, 0)?;
            let opaque = if own(vm, t)?.borrow().transparent { 0 } else { 0xFF00_0000 };
            let color = premultiply(color | opaque);
            each(vm, t, &arg(a, 0), |_, _, _| color)
        })
        .method("colorTransform", |vm, t, a| {
            let color = read_color(vm, &arg(a, 1));
            each(vm, t, &arg(a, 0), |pixel, _, _| recolor(pixel, color))
        })
        .method("copyPixels", copy_pixels)
        .method("draw", draw)
        .method("drawWithQuality", draw)
        .method("floodFill", flood_fill)
        .method("threshold", threshold)
        .method("getColorBoundsRect", color_bounds)
        .method("hitTest", hit_test)
        .method("copyChannel", copy_channel)
        .method("noise", noise)
        .method("perlinNoise", perlin_noise)
        .method("paletteMap", palette_map)
        .method("merge", merge)
        .method("scroll", scroll)
        .method("compare", compare)
        .method("applyFilter", |vm, t, a| {
            let target = own(vm, t)?;
            let source = own(vm, &arg(a, 0))?;
            let rect = rect_arg(vm, &arg(a, 1), "sourceRect")?;
            let [dx, dy] = geom::fields::<2>(vm, &arg(a, 2)).map(|n| n as i32);
            let filter = crate::filters::read(vm, &arg(a, 3))?;
            let mut layer = Pixmap::clone(&source.borrow().pixels);
            if let Some(filter) = filter {
                crate::filters::apply(&mut layer, &filter, 1.0, 1.0);
            }
            let layer = Surface { pixels: Arc::new(layer), transparent: true, disposed: false };
            let mut target = target.borrow_mut();
            let [left, top, right, bottom] = layer.clip(rect);
            for y in top..bottom {
                for x in left..right {
                    target.set(x - rect[0] + dx, y - rect[1] + dy, layer.get(x, y));
                }
            }
            Ok(Value::Undefined)
        })
        .method("generateFilterRect", |_, _, a| Ok(arg(a, 0)))
        .method("getPixels", |vm, t, a| {
            let pixels = read_rect(vm, t, a)?;
            let array = vm.alloc(vm.native_class("ByteArray"));
            let array = Value::Object(array);
            let data = pixels.into_iter().flat_map(u32::to_be_bytes).collect();
            bytes::own(vm, &array)?.data = data;
            Ok(array)
        })
        .method("getVector", |vm, t, a| {
            let pixels = read_rect(vm, t, a)?;
            Ok(vm.new_vector(Type::Uint, pixels.into_iter().map(Value::Uint).collect()))
        })
        .method("setPixels", |vm, t, a| {
            let source = arg(a, 1);
            let data = bytes::own(vm, &source)?;
            let mut at = data.pos;
            let copy = data.data.clone();
            let result = each(vm, t, &arg(a, 0), |old, _, _| {
                let part = copy.get(at..at + 4).and_then(|p| <[u8; 4]>::try_from(p).ok());
                at += 4;
                part.map_or(old, |p| premultiply(u32::from_be_bytes(p)))
            })?;
            let data = bytes::own(vm, &source)?;
            data.pos = at.min(data.data.len());
            Ok(result)
        })
        .method("setVector", |vm, t, a| {
            let mut colors = Vec::new();
            for value in array::items(vm, &arg(a, 1)).unwrap_or_default() {
                colors.push(vm.to_i32(&value)? as u32);
            }
            let mut colors = colors.into_iter();
            each(vm, t, &arg(a, 0), |old, _, _| colors.next().map_or(old, premultiply))
        })
        .method("histogram", |vm, t, a| {
            let rect = match arg(a, 0) {
                Value::Object(o) => Value::Object(o),
                _ => make(vm, "Rectangle", &[0.0, 0.0, 8192.0, 8192.0]),
            };
            let pixels = read_rect(vm, t, &[rect])?;
            let mut lists = Vec::new();
            for shift in [16, 8, 0, 24] {
                let mut counts = vec![0u32; 256];
                pixels.iter().for_each(|p| counts[(p >> shift & 0xFF) as usize] += 1);
                let counts = counts.into_iter().map(|c| Value::Number(c as f64)).collect();
                lists.push(vm.new_vector(Type::Number, counts));
            }
            Ok(vm.new_vector(Type::Object, lists))
        })
        .method("pixelDissolve", |vm, t, a| {
            copy_pixels(vm, t, a)?;
            Ok(Value::Int(0))
        })
        .method("lock", nothing)
        .method("unlock", nothing)
        .build();
    let drawable = vm.native_class("IBitmapDrawable");
    let class = vm.native_class("BitmapData");
    vm.classes[class.0 as usize].interfaces.push(drawable);

    vm.define("flash.display", "Bitmap", "DisplayObject")
        .slot("pixelSnapping", Value::str("auto"), Type::Str)
        .slot("\0data", Value::Null, Type::Any)
        .init(|vm, this, args| {
            crate::display::display_init(vm, this, &[])?;
            let id = crate::display::this_id(vm, this)?;
            // Bitmaps placed by a timeline already know what they show.
            // Classes for embedded images pass on a null for them.
            if let Some(data) = args.first()
                && (!data.is_nothing() || host(vm).node(id).picture.is_none())
            {
                set_data(vm, this, std::slice::from_ref(data))?;
            }
            if let Some(snapping) = args.get(1).filter(|v| !v.is_nothing()) {
                crate::events::set(vm, this, "pixelSnapping", snapping.clone())?;
            }
            if let Some(smooth) = args.get(2) {
                host(vm).node_mut(id).smooth = smooth.to_bool();
            }
            Ok(Value::Undefined)
        })
        .accessor(
            "bitmapData",
            |vm, this, _| {
                let known = crate::events::get(vm, this, "\0data")?;
                if !known.is_nothing() {
                    return Ok(known);
                }
                let id = crate::display::this_id(vm, this)?;
                let Some(picture) = host(vm).node(id).picture.clone() else { return Ok(Value::Null) };
                let node = host(vm).node(id);
                let (library, character) = (node.library, node.character);
                let class = stage::linked_class(vm, library, character)?;
                let base = vm.native_class("BitmapData");
                let class = class.filter(|c| vm.is_subclass(*c, base)).unwrap_or(base);
                let data = Value::Object(vm.alloc_with(class, Native::Shared(Rc::new(picture))));
                crate::events::set(vm, this, "\0data", data.clone())?;
                Ok(data)
            },
            set_data,
        )
        .accessor(
            "smoothing",
            |vm, this, _| {
                let id = crate::display::this_id(vm, this)?;
                Ok(host(vm).node(id).smooth.into())
            },
            |vm, this, args| {
                let id = crate::display::this_id(vm, this)?;
                host(vm).node_mut(id).smooth = arg(args, 0).to_bool();
                Ok(Value::Undefined)
            },
        )
        .build();
}

fn set_data(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let id = crate::display::this_id(vm, this)?;
    let picture = picture_of(vm, &arg(args, 0));
    let node = host(vm).node_mut(id);
    node.kind = Kind::Bitmap;
    node.picture = picture;
    crate::events::set(vm, this, "\0data", arg(args, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> Pixmap {
        let mut picture = Pixmap::new(40, 30).unwrap();
        for (n, pixel) in picture.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let n = (n as u32).wrapping_mul(0x9E37_79B1);
            *pixel = premultiply(if n % 3 == 0 { n | 0xFF00_0000 } else { n });
        }
        picture
    }

    #[test]
    fn wide_pixels_round_like_single_channels() {
        let (a, b) = ([200, 3, 90, 210], [17, 255, 128, 254]);
        for part in 0..=255u32 {
            let shared = a.map(|n: u8| ((n as u32 * part + 127) / 255) as u8);
            assert_eq!(Wide::new(a).share(part).pixel(), shared);
            let mixed = std::array::from_fn(|i| ((a[i] as u32 * (256 - part) + b[i] as u32 * part + 128) >> 8) as u8);
            assert_eq!(mix(a, b, part), mixed);
        }
        assert_eq!(over(b, a), [203, 48, 113, 255]);
        assert_eq!(over([255; 4], [255, 0, 0, 10]), [255, 245, 245, 255]);
    }

    #[test]
    fn unrotated_pictures_match_the_general_way() {
        let picture = picture();
        let mut mask = Mask::new(64, 48).unwrap();
        mask.data_mut().iter_mut().enumerate().for_each(|(n, value)| *value = (n * 5) as u8);
        // None of these look exactly at the border between two pixels, where both
        // neighbours are right.
        for place in [(1.0, 1.0, 7.3, -4.6), (1.0, 1.0, -9.0, 30.0), (2.5, 1.7, -8.2, 3.1), (-1.0, 0.4, 50.2, 1.45)]
        {
            for (smooth, mask, opacity) in [(false, None, 1.0), (false, Some(&mask), 0.5), (true, None, 1.0)] {
                let place = Transform::from_row(place.0, 0.0, 0.0, place.1, place.2, place.3);
                let mut ours = Pixmap::new(64, 48).unwrap();
                ours.fill(tiny_skia::Color::from_rgba8(10, 90, 200, 255));
                let mut theirs = ours.clone();
                let mut color = ColorTransform::default();
                color.multiply[3] = opacity;
                assert!(blit(&picture, &mut ours.as_mut(), place, smooth, color, mask));
                let quality =
                    if smooth { tiny_skia::FilterQuality::Bilinear } else { tiny_skia::FilterQuality::Nearest };
                let paint = PixmapPaint { opacity, quality, ..PixmapPaint::default() };
                theirs.draw_pixmap(0, 0, picture.as_ref(), &paint, place, mask);
                let far = ours.data().iter().zip(theirs.data()).filter(|(a, b)| a.abs_diff(**b) > 4);
                assert_eq!(far.count(), 0, "{place:?} {smooth} {opacity}");
            }
        }
    }
}
