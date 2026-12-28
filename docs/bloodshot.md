# Bloodshot features

[Bloodshot](https://github.com/anomalyco/bloodshot) is not a second renderer here. The Vulkan stage (`stage.md`) draws every frame, and a film can ask for single things Bloodshot works out. A film that asks for none needs no Bloodshot.

## Rain

A shot's `rain` (`film.md`) is how hard it rains, from 0 to 1. Bloodshot's particle system says where each drop is (`crates/studio/bloodshot/studio_rain.blood`). studio finds what the drop has landed on, the window or a raised element, and the stage draws it as a streak, or as a splash once it has landed. The stage draws rain in the scene with its own camera, so raised elements hide what falls behind them, and each drop blurs by its own distance.

The rain is the same on every render of the same film.

## Setting up

Clone Bloodshot outside this repository and set up its toolchain as its README says, until `./scripts/bloodshot build <film>` works. Set `STUDIO_BLOODSHOT` to that checkout where `studio render` or `studio serve` runs. On Linux without a `blood` compiler it finds by itself, set `BLOOD_CC` to the C compiler to use, such as `clang-20`. studio copies its helper into the checkout's `src/examples/studies/` and builds it on first use. Rain has been run with Bloodshot at commit 79f0a14.

```
STUDIO_BLOODSHOT=../bloodshot studio render fixtures/film/inkling-rain.film.json out.mp4 \
    --twin copies/inkling/index.html --from 14.9 --to 22.9
```

It is not set up for Windows yet: Bloodshot needs MSVC there.
