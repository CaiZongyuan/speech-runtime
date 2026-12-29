# Drive the portable core with timestamped PCM

An embedding application may already own its audio devices and event loop. Use timestamped PCM, explicit playback feedback and synchronous state transitions as the common contract so a native worker, a browser Worker and a virtual clock can exercise the same policy. Device management and asynchronous scheduling belong in adapters around that contract.

The playback owner has the last opportunity to discard cancelled audio. Its render receipts establish delivery, and a separate acknowledgement confirms the cutoff for a cancelled generation. [Core SDK contract](../CORE.md#cancellation-and-release)
