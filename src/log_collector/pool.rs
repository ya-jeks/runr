//! Buffer pool for efficient log collection.
//!
//! This module provides a bounded object pool for reusing `BytesMut` buffers
//! during log collection. It limits memory usage by capping the number of
//! pooled buffers and automatically dropping excess buffers.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use bytes::BytesMut;

// ============================================================================
// Configuration
// ============================================================================

/// Maximum number of buffers to keep in the pool.
/// Limits memory usage to ~512KB (64 * 8KB) instead of unbounded growth.
const MAX_POOL_SIZE: usize = 64;

/// Default buffer size in bytes (8KB).
/// For most logs 8-16KB is sufficient.
const DEFAULT_BUFFER_SIZE: usize = 8_192;

/// Cached buffer size value (initialized once from environment or default).
static BUFFER_SIZE_CACHE: OnceLock<usize> = OnceLock::new();

/// Returns the buffer size for log collection.
///
/// Checks the `RUNR_LOG_BUFFER_SIZE` environment variable first,
/// falls back to `DEFAULT_BUFFER_SIZE` if not set or invalid.
pub fn get_log_buffer_size() -> usize {
    *BUFFER_SIZE_CACHE.get_or_init(|| {
        std::env::var("RUNR_LOG_BUFFER_SIZE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_BUFFER_SIZE)
    })
}

// ============================================================================
// BoundedPool - Generic bounded object pool
// ============================================================================

/// A bounded pool that limits the maximum number of stored objects.
///
/// When the pool is full, returned objects are dropped instead of being stored.
/// This prevents unbounded memory growth in high-throughput scenarios.
pub struct BoundedPool<T> {
    objects: Mutex<Vec<T>>,
    max_size: usize,
}

impl<T> BoundedPool<T> {
    /// Creates a new bounded pool with the specified maximum size.
    pub fn new(max_size: usize) -> Self {
        Self {
            objects: Mutex::new(Vec::with_capacity(max_size)),
            max_size,
        }
    }

    /// Takes an object from the pool, or creates a new one using the factory.
    ///
    /// If the pool is empty, the factory function is called to create a new object.
    /// The lock is released before calling the factory to avoid holding it during allocation.
    pub fn pull<F>(&self, factory: F) -> T
    where
        F: FnOnce() -> T,
    {
        let mut guard = self.objects.lock().expect("pool lock poisoned");
        match guard.pop() {
            Some(item) => item,
            None => {
                drop(guard); // Release lock before allocation
                factory()
            }
        }
    }

    /// Returns an object to the pool.
    ///
    /// If the pool is already at capacity, the object is dropped instead.
    pub fn return_to_pool(&self, item: T) {
        let mut guard = self.objects.lock().expect("pool lock poisoned");
        if guard.len() < self.max_size {
            guard.push(item);
        }
        // Otherwise item is dropped when it goes out of scope
    }
}

// ============================================================================
// PooledBuffer - RAII wrapper for automatic buffer return
// ============================================================================

/// RAII guard that automatically returns the buffer to the pool when dropped.
///
/// This struct wraps a `BytesMut` buffer and ensures it is returned to the
/// global pool when the guard goes out of scope, enabling buffer reuse.
pub struct PooledBuffer {
    buffer: Option<BytesMut>,
    pool: &'static Arc<BoundedPool<BytesMut>>,
}

impl Deref for PooledBuffer {
    type Target = BytesMut;

    fn deref(&self) -> &Self::Target {
        self.buffer.as_ref().expect("buffer already taken")
    }
}

impl DerefMut for PooledBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.buffer.as_mut().expect("buffer already taken")
    }
}

impl Drop for PooledBuffer {
    fn drop(&mut self) {
        if let Some(buf) = self.buffer.take() {
            self.pool.return_to_pool(buf);
        }
    }
}

// ============================================================================
// Global pool and public API
// ============================================================================

/// Global buffer pool shared across all log collectors.
pub static GLOBAL_BUFFER_POOL: LazyLock<Arc<BoundedPool<BytesMut>>> =
    LazyLock::new(|| Arc::new(BoundedPool::new(MAX_POOL_SIZE)));

/// Acquires a buffer from the global pool.
///
/// Returns a `PooledBuffer` that will automatically return the buffer
/// to the pool when dropped. The buffer is cleared before being returned
/// to ensure no stale data remains.
pub fn get_buffer() -> PooledBuffer {
    let size = get_log_buffer_size();
    let mut buf = GLOBAL_BUFFER_POOL.pull(|| BytesMut::with_capacity(size));

    // Clear any leftover data from previous use
    if !buf.is_empty() {
        buf.clear();
    }

    PooledBuffer {
        buffer: Some(buf),
        pool: &GLOBAL_BUFFER_POOL,
    }
}
