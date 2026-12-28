# Attendance policies (reference only)

Developer-confirmed TP-01–TP-07 remain subject to formal HIRAIYA management approval. The authoritative API/writer, not Tokimori, enforces them.

- Rounded official Time In/Out: minute 00–15 inclusive rounds to hour; 16–44 to :30; 45–59 to next hour, Asia/Manila. Preserve actual event timestamp; breaks and pauses are not rounded.
- Eight hours active work from official rounded start; midnight does not reset shift.
- LB 30m unlocks after 3h cumulative active work. B1 15m after 1h active work. B2 15m only after B1 fully consumed.
- Unused break minutes carry within same shift. LB overflows into B1 then B2 then excess; B1 into B2 then excess; B2 into excess. Short breaks never consume lunch.
- Excess documented, excluded from active work once without additional punitive deduction.
- Pause/Resume stops/restarts work accrual and does not consume break allowance. Invalid transitions are rejected by server.
- Official hours, reviewer permissions, corrections and approved non-working-day treatment remain server-side.

Live captions present server timestamps and timer snapshots, not continuously updated local countdown messages. Use My Progress or the web dashboard for the latest authoritative information.
