# Working on Everywhere

## RAM

Everywhere promises 3 million files in under 50 MB of RAM. Any feature that could blow up RAM use, or
that measurably adds to it, must be questioned and confirmed with the maintainer before it is built:
say what it costs, measured or estimated, and offer a lighter alternative.

- This covers things like per-file caches, thumbnails, loading shell extensions or COM handlers,
  threads with big buffers, and anything that grows with the index or a folder's size.
- Measure private bytes before and after when in doubt.
- Don't hide a cost to get under the limit, such as moving work into a helper process.
- Small fixed costs, like a flag per row, don't need asking, but mention them.
