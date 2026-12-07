# Tasks

Each task has its own file here, `task1.film.json` to `task8.film.json`. Do task N only in `taskN.film.json`. Every file starts as the same trailer film, except task 8's, which is broken on purpose.

1. Lower the push-in distance param's default to 300, and let it go as low as 150.
2. In the hero pose, move the camera target to [420, 260] and raise the key light's peak to 1.2. The key light should stay centred on the camera target.
3. Add a shot `linger` starting at 23 s that holds the hero pose with depth-of-field blur 0.02. The black shot still starts at 25.2 s.
4. Start the capture shot at 10 s instead of 9.5 s, and make its ease take 2 s instead of 2.2 s.
5. Add ticks cues with gain 0.55 every 0.7 s from 18.1 s through 22.3 s, inclusive.
6. Make the swell `found` cue land 0.3 s after the Enter key press instead of at the start of the found shot. If the Enter press is retimed later, the cue must follow it.
7. In the black shot, add a third title, "Available now", in the url style, fading in from 31 s to 32 s the same way the others fade in.
8. This film does not check. Fix every problem so it checks clean. Where a broken value's intent is clear from the rest of the film, restore that; the window lift should be 30.
