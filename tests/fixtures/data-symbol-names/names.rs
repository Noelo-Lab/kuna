#![no_std]
use core::sync::atomic::Ordering;
pub mod startup {
    pub mod allocator {
        use core::sync::atomic::AtomicUsize;
        pub static ALLOCATOR: AtomicUsize = AtomicUsize::new(7);
    }
}
static mut TABLE: [u32; 4] = [1, 2, 3, 4];
#[no_mangle]
pub extern "C" fn bump(i: usize) -> usize {
    unsafe { TABLE[i & 3] += 1; }
    startup::allocator::ALLOCATOR.fetch_add(i, Ordering::Relaxed) + unsafe { TABLE[(i + 1) & 3] as usize }
}
