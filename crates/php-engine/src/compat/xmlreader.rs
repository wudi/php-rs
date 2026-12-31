#[cfg(feature = "ext-xmlreader")]
#[test]
fn fiber_stream_callbacks() {
    super::assert_php(
        super::shared::XMLREADER_FIBER_STREAM_CALLBACKS,
        b"read:a\nread:b\nanswer-a\nanswer-b\n",
        0,
    );
}
