## Editing

Edit the film's JSON file directly with your own file tools, then run `film check <film>`. To move many times at once, use `film shift` (above) instead of editing each time by hand; then go back to editing the file.

When the film is clean, `check` prints `ok`. It then says what changed on screen since the last clean check: shot timing, every frame field that moved, titles, the script, and cues added, moved or removed. When the film is not clean, it lists every problem with its location. Run it after each edit, so each report covers one change.

Keep the file valid JSON, and keep shots in time order. `film fmt <film>` rewrites the file in its standard layout.
