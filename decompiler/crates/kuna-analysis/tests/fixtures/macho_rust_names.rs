// Mach-O Rust symbol names: rustc spells its v0 names `__R...` and its legacy
// names `__ZN...` in a Mach-O image (the platform prepends `_`). Recipe in
// macho_rust_names.provenance.
#![no_std]
#![no_main]

use core::panic::PanicInfo;

pub mod geometry {
    pub struct Point {
        pub x: i64,
        pub y: i64,
    }

    #[inline(never)]
    pub fn manhattan(point: &Point) -> i64 {
        point.x.abs() + point.y.abs()
    }
}

#[inline(never)]
pub fn sum_points(points: &[geometry::Point]) -> i64 {
    let mut total = 0;
    for point in points {
        total += geometry::manhattan(point);
    }
    total
}

#[inline(never)]
pub fn nth_x(points: &[geometry::Point], index: usize) -> i64 {
    points[index].x
}

#[no_mangle]
pub extern "C" fn start(points: *const geometry::Point, len: usize) -> i64 {
    let points = unsafe { core::slice::from_raw_parts(points, len) };
    sum_points(points) + nth_x(points, len / 2)
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
