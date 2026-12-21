# GIF image support research

The version-pinned [`image` 0.25.10 GIF codec documentation](https://docs.rs/image/0.25.10/image/codecs/gif/index.html) says GIF decoding is available with the crate's `gif` feature. Its [`GifDecoder` implementation](https://docs.rs/image/0.25.10/src/image/codecs/gif.rs.html) implements `ImageDecoder::read_image` by reading the next frame; collecting every animation frame is a separate `AnimationDecoder` operation. Kiln can therefore decode one static first frame through its existing generic `ImageReader` path without retaining or scheduling animation frames.

The crate's [0.25.10 manifest](https://docs.rs/crate/image/0.25.10/source/Cargo.toml) makes the GIF codec and color quantization optional under the `gif` feature. Kiln should keep its existing encoded-byte, dimension, pixel-count, decoder-allocation, per-image RGBA, and page-memory limits, validate the declared MIME type against the GIF signature, and report animation as unsupported rather than implying playback.

This is static-image support only: no animation timing, frame disposal/composition loop, or playback UI is planned in this milestone. The image crate remains a decoder; Kiln's original layout and software painter still control displayed geometry and pixels.
