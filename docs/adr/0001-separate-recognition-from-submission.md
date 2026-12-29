# Keep recognition stability separate from submission

TinyASR can replace an entire session at finish, including words it previously marked stable. The SDK’s dictation layer tracks submitted revisions and manual edits separately from recognition results. It applies revisions to untouched draft ranges and returns conflicting changes as suggestions for the host to present.

[TinyASR event contract](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs#L126-L135) · [Dictation requirements](../PLAN.md#32-m1-streaming-asr-and-intelligent-dictation-baseline)
