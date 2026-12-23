# Commit metadata is read for the rows on screen

The plan kept every loaded commit's author, date and subject resident. We decided that the graph Snapshot holds only ids and lanes, and that `app` asks for the metadata of the rows on screen, and some around them, as an Interactive Read Job.

On the kernel, metadata for 1.5M commits means decoding 1.5M objects before the last row can be shown, and hundreds of megabytes afterwards. A screen of rows is about 50 objects, which decode in well under a frame's time. ADR 0003 had already left memory as a live risk.

## Consequences

- A row scrolled to very fast can draw its lanes a frame before its text.
- Message search can't read from memory. It scans objects in the Background lane and publishes hits as it finds them.
- The history walk no longer produces `Oid` strings: a layout stores ids as raw bytes.
