use film::{Anchors, Film};

pub fn test_film() -> Film {
    Film::from_json(TEST_FILM_JSON).expect("valid sound test film")
}

pub fn anchors() -> Anchors {
    Anchors {
        lenient: true,
        ..Anchors::default()
    }
}

// The sound source's fixed storyboard as data: a still macro, a pull-back, a static wide,
// then a title fading in and out over black. The real trailer's breathing macro is useful
// end-to-end but cannot test exact silence while the camera rests.
const TEST_FILM_JSON: &str = r##"{
  "id": "inkling",
  "title": "inkling sound test film",
  "duration": 32,
  "params": {
    "macroDistance": { "label": "Macro distance", "value": 60, "min": 20, "max": 400, "unit": "pt" },
    "pullDistance": { "label": "Pull-back distance", "value": 1150, "min": 400, "max": 2400, "unit": "pt" }
  },
  "base": {
    "camera.focalLength": 50,
    "camera.distance": 1150,
    "camera.elevation": 58,
    "camera.azimuth": -16,
    "camera.roll": -3,
    "camera.target": [720, 450],
    "dof.focusDistance": 1150,
    "dof.blur": 0.05,
    "light.centre": [460, 650],
    "light.sigma": 620,
    "light.edge": 0.85,
    "light.peak": 1.08,
    "grade.exposure": 1.75,
    "grade.bloom": 0.55,
    "grade.shoulder": 0.7,
    "grade.vignette": 0.6,
    "grade.grain": 0.05,
    "grade.fade": 0,
    "window.subpixel": 1,
    "window.glassSheen": 0.01,
    "window.lift": 30,
    "twinTime": 0
  },
  "poses": {
    "blot": {
      "camera.target": [40, 40],
      "camera.distance": "$macroDistance",
      "camera.focalLength": 85,
      "dof.focusDistance": "$macroDistance",
      "dof.blur": 0.4
    },
    "wide": {
      "camera.target": [720, 450],
      "camera.distance": "$pullDistance",
      "camera.focalLength": 33,
      "dof.focusDistance": "$pullDistance",
      "dof.blur": 0.05
    }
  },
  "shots": [
    { "id": "blot", "name": "Blot", "start": 0, "pose": "blot", "set": { "twinTime": "local" } },
    { "id": "pull", "name": "Pull back", "start": 4, "move": { "from": "blot", "to": "wide", "k": "inOutCubic(u)" }, "set": { "twinTime": "t" } },
    { "id": "alive", "name": "Alive", "start": 12, "pose": "wide", "set": { "twinTime": "t" } },
    {
      "id": "black",
      "name": "Black",
      "start": 24,
      "pose": "wide",
      "set": { "grade.fade": "ramp(t, 24, 25)", "twinTime": 24 },
      "titles": [
        {
          "text": "Find it by describing it.",
          "opacity": "ramp(t, 25, 26) * (1 - ramp(t, 29, 30))",
          "style": "headline"
        }
      ]
    }
  ],
  "cues": [],
  "script": { "actions": [] }
}"##;
