# Shell continuity receive order

All three original repeats and the release-native run passed the continuity assertions per lane (Local 3/3 titles, controller-dials 4/4, worker-dials 4/4). The reconnect capture waits for the post-reload replacement and both idle activity publications rather than closing after the reload reply.

- Ten of eleven lane/title pairs had one original order in three runs. All ten matched the native contract after re-projection under `ca6486776`. In the two controller-dials handoff titles, startup settings move past the session row and fact without changing any payload or gated track.
- Worker-dials reconnect is unstable-original: runs 1/2 had 50 frames and run 3 had 47. A short running/working publication and one executor-state frame account for the count difference around reconnect; both original orders drain the same rows before the turn's finish and deliver both reload activity frames. Release native has 47 frames and matches the third original's contract, with executor readiness interleaved differently. The title has no strict golden.
