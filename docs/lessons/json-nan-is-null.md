serde_json writes a NaN `f64` as `null`, and a plain `f64` field refuses `null` when it is read back, so one NaN fails the whole reply.

`ChannelStatus::effective_temp` is NaN while a channel has no temperature.
On 2026-11-25 Kuba unticked the GPU channel's only sensor. The daemon kept
working and sent `"effective_temp":null`, but the UI's
`Vec<ChannelStatus>` parse failed for every channel. `unwrap_or_default()`
made the list empty without a message. The UI then clamped the selected
channel to 0, so the next sensor click in the developer panel changed the
CPU cooler instead of the GPU fans. The CPU cooler then followed the GPU core
temperature while the CPU ran near 97 °C.

Rules that came out of it:

- Every `f64` that can be NaN and crosses IPC reads `null` as NaN
  (`nan_if_null` in `engine.rs`), with a round-trip test.
- UI state that indexes into a reply (the selected channel) must not move
  when the reply is empty or did not parse.
