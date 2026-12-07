# Director's notes on revise.film.json

Apply these in order. A later note can change what an earlier one did.

1. Insert a new 3 s shot `recall` (name "Recall") at 14.9 s, between capture and describe. Everything at or after 14.9 s moves 3 s later, so the film runs 37 s: shots, script actions, cues, title fades, the end fade (`grade.fade`) and the moment the app stops (`twinTime`). Leave the modifiers alone. The recall shot holds the capture pose, with the camera 80 pt closer than the capture pose's distance and depth-of-field blur 0.08.
2. Add a param `recallPush`: label "Recall push-in", value 80, from 0 to 200 in steps of 5, unit "pt". The recall shot's push-in should read it.
3. In the recall shot, the app types "harbor" into `@search-field` at 6 characters per second. It starts 0.5 s into the shot, tied to the shot's start, and has the id `harbor`. 0.4 s after the typing ends, it presses Escape, tied to the typing.
4. Inside the recall shot, ticks play every 0.5 s from 15 s through 17.5 s at gain 0.4.
5. The swell `root` cue should land when the recall shot starts, tied to it.
6. In the found shot, the push-in ease should take 5 s instead of 6.4 s. The black shot continues the same ease; keep the two seamless.
7. Add a caption title to the recall shot: "Everything you saved, in one place". It fades in over the shot's first second and out over its last half second, eased, and tied to the shot so the fades follow its start and length.
8. The pointer move that lands on the first result goes to [304, 363] now. Make it go to [320, 380], and take 1.8 s instead of 1.6 s.
9. Every ticks cue at gain 0.9 drops to gain 0.8.
10. Change of plan: the recall shot lasts 2.5 s, not 3 s. Everything after it moves 0.5 s earlier, so the film runs 36.5 s. What happens inside the recall shot stays where it is, except that its ticks now stop at 17 s.
11. Add a `room` cue at gain 0.3 at the start of each shot from capture onwards (capture, recall, describe, found and black), each tied to its shot.
