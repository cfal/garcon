# Shell command surrogate receive order

Original: Bun 1.4.3, three serial runs per lane. Native: optimized controller and worker built from `0f78f6224`, one serial run per lane. Each run passed the mounted test, including the failure receipts and the check that no malformed command ran. All three original samples per lane agreed on receive order, gated tracks, and payloads.

| Lane | Original | Release native | Observed difference |
|---|---|---|---|
| Local | 3/3, one order | 1/1 | Same 43-frame order and tracks. Two refused-input audit rows contain U+FFFD instead of the lone surrogate. |
| Controller dials | 3/3, one order | 1/1 | Same audit-text substitutions. Native sends two additional frames on socket 1 after the failed resume: processing `null`, then activity `error`. |
| Worker dials | 3/3, one order | 1/1 | Same audit-text substitutions and additional frames as controller dials. |

The initial chat's row 1 and the resumed chat's row 6 are the only differing text payloads. The additional remote frames duplicate the settled state but are absent from all three original captures (43 original frames versus 45 native). These are payload and frame-inventory differences, not accepted interleaving. Section 6's exception for literal failures allows a pre-retire failure before processing settles; it does not account for the additional frames. The original goldens are unchanged by this classification.
