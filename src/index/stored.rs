//! Long-lived index memory, kept away from the main heap.
//!
//! A scan makes millions of short-lived allocations. Mixed in with those, compressed blocks pin
//! half-empty heap pages for good, which cost about 10 MB on a 3 million file index. So large blocks
//! get pages of their own, which go straight back to Windows when freed, and small ones share a
//! separate heap.

use std::ptr::NonNull;
use std::sync::OnceLock;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Memory::*;

/// From here up, rounding to whole pages wastes less than a heap would lose to holes.
const OWN_PAGES: usize = 16 * 1024;

struct Heap(HANDLE);

// SAFETY: heaps created without HEAP_NO_SERIALIZE may be used from any thread.
unsafe impl Send for Heap {}
// SAFETY: as above.
unsafe impl Sync for Heap {}

fn small_heap() -> HANDLE {
    static HEAP: OnceLock<Heap> = OnceLock::new();
    // SAFETY: creates a growable, serialized heap that lives as long as the process.
    HEAP.get_or_init(|| {
        Heap(unsafe { HeapCreate(HEAP_FLAGS(0), 0, 0) }.expect("out of memory creating the index heap"))
    })
    .0
}

/// An immutable slice outside the main heap.
pub struct Stored<T: Copy> {
    start: NonNull<T>,
    len: usize,
}

// SAFETY: it owns plain data and only hands out shared references to it.
unsafe impl<T: Copy + Send> Send for Stored<T> {}
// SAFETY: as above.
unsafe impl<T: Copy + Sync> Sync for Stored<T> {}

impl<T: Copy> Stored<T> {
    pub fn new(data: &[T]) -> Self {
        if data.is_empty() {
            return Self::default();
        }
        // Both allocators align to at least 16 bytes.
        const { assert!(align_of::<T>() <= 16) };
        let bytes = size_of_val(data);
        // SAFETY: the allocation is at least `bytes` long and is checked for null.
        unsafe {
            let memory = if bytes >= OWN_PAGES {
                VirtualAlloc(None, bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
            } else {
                HeapAlloc(small_heap(), HEAP_FLAGS(0), bytes)
            };
            let start = NonNull::new(memory.cast::<T>()).expect("out of memory growing the index");
            std::ptr::copy_nonoverlapping(data.as_ptr(), start.as_ptr(), data.len());
            Self { start, len: data.len() }
        }
    }

    /// What the allocation really costs.
    pub fn heap_bytes(&self) -> usize {
        let bytes = size_of_val(&**self);
        if bytes >= OWN_PAGES { bytes.next_multiple_of(4096) } else { bytes }
    }
}

impl<T: Copy> Default for Stored<T> {
    fn default() -> Self {
        Self { start: NonNull::dangling(), len: 0 }
    }
}

impl<T: Copy> std::ops::Deref for Stored<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: `start` is valid for `len` items, or dangling and aligned when `len` is zero.
        unsafe { std::slice::from_raw_parts(self.start.as_ptr(), self.len) }
    }
}

impl<T: Copy> Drop for Stored<T> {
    fn drop(&mut self) {
        if self.len == 0 {
            return;
        }
        let bytes = self.len * size_of::<T>();
        let memory = self.start.as_ptr().cast();
        // SAFETY: freed once, by whichever allocator `new` chose for this size.
        unsafe {
            if bytes >= OWN_PAGES {
                let _ = VirtualFree(memory, 0, MEM_RELEASE);
            } else {
                let _ = HeapFree(small_heap(), HEAP_FLAGS(0), Some(memory.cast_const()));
            }
        }
    }
}
