# Teaser spec for author.film.json

`author.film.json` starts as a skeleton: the base, a 12 s duration, and one shot `open` that holds nothing yet. Build this film in it.

- **Param `closeDistance`:** label "Close distance", value 220, from 120 to 400 in steps of 5, unit "pt".
- **Pose `overview`:** camera target [720, 450], distance 1100, focal length 35, elevation 55. Light centred at [720, 450].
- **Pose `close`:** extends overview. Camera target [380, 240], distance `closeDistance`, focal length 50. Light centred on the target, with peak 1.15. Depth-of-field blur 0.02.
- **Shots:**
  - `open` from 0 s holds overview.
  - `push` from 3 s moves from overview to close, easing in and out (`inOutCubic`) over its first 2.5 s, then holds.
  - `end` from 9 s holds close. It fades the grade out (`grade.fade` from 0 to 1, eased) between 10.5 s and 11.5 s. It also fades in a headline title "inkling" between 9.5 s and 10.2 s, eased.
- **Script:**
  - Click `@search-pill` at 1 s.
  - At 1.6 s, type "tide tables" into `@search-field` at 8 characters per second, with id `q`.
  - Press Enter 0.3 s after the typing ends, tied to it.
- **Cues:**
  - Ticks at gain 0.6 every 0.5 s, from 0.5 s through 2.5 s.
  - A swell cue with note "push" at gain 1, when the push shot starts, tied to it.
  - An ink cue at gain 0.8 at the Enter press, tied to it.
