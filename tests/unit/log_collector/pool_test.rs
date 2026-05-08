use bytes::BytesMut;
use runr::log_collector::pool::{BoundedPool, get_buffer};

#[test]
fn should_reuse_buffers_from_pool() {
    // Use a local pool instance to avoid interference from other tests
    // that may use the global pool concurrently.
    let pool = BoundedPool::new(4);

    let buf_ptr;
    {
        let buf: BytesMut = pool.pull(|| BytesMut::with_capacity(1024));
        buf_ptr = buf.as_ptr();
        pool.return_to_pool(buf);
    }

    let buf2: BytesMut = pool.pull(|| BytesMut::with_capacity(1024));
    let buf2_ptr = buf2.as_ptr();

    assert_eq!(buf_ptr, buf2_ptr, "Buffer should be reused from the pool");
}

#[test]
fn should_be_able_to_clear_buffer_on_reuse() {
    {
        let mut buf = get_buffer();
        buf.extend_from_slice(b"hello");
    }

    let buf2 = get_buffer();
    assert!(
        buf2.is_empty(),
        "Reusable buffer should be automatically cleared by get_buffer"
    );
}
