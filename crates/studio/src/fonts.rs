//! The fonts a copy finds by name. On Windows they are the system's. Elsewhere Windows'
//! own fonts are missing, so open fonts with the same advance widths stand in for them,
//! and copies lay out alike on both: Liberation for Arial, Times New Roman and Courier New,
//! and Selawik for Segoe UI. The generic families (`sans-serif`, `system-ui`, ...) map as
//! they do on Windows, whatever the machine has installed.

use parley::FontContext;

#[cfg(windows)]
pub(crate) fn context() -> Option<FontContext> {
    None
}

#[cfg(not(windows))]
pub(crate) fn context() -> Option<FontContext> {
    use std::sync::OnceLock;
    // Scanning the system's fonts and parsing ours is slow; every document gets a clone.
    static BASE: OnceLock<FontContext> = OnceLock::new();
    Some(BASE.get_or_init(stand_ins::context).clone())
}

#[cfg(not(windows))]
mod stand_ins {
    use parley::FontContext;
    use parley::fontique::{Blob, Collection, CollectionOptions, FontInfoOverride, GenericFamily, SourceCache};
    use std::sync::Arc;

    macro_rules! fonts {
        ($($name:literal),*) => {
            &[$(include_bytes!(concat!("../../../fixtures/fonts/linux/", $name, ".ttf"))),*]
        };
    }

    /// Each Windows family with the faces that stand in for it and the generic families
    /// Windows gives it. Consolas has no open twin; Liberation Mono is wider.
    const FAMILIES: &[(&str, &[&[u8]], &[GenericFamily])] = &[
        (
            "Arial",
            fonts!("LiberationSans-Regular", "LiberationSans-Bold", "LiberationSans-Italic", "LiberationSans-BoldItalic"),
            &[GenericFamily::SansSerif],
        ),
        (
            "Times New Roman",
            fonts!("LiberationSerif-Regular", "LiberationSerif-Bold", "LiberationSerif-Italic", "LiberationSerif-BoldItalic"),
            &[GenericFamily::Serif],
        ),
        (
            "Courier New",
            fonts!("LiberationMono-Regular", "LiberationMono-Bold", "LiberationMono-Italic", "LiberationMono-BoldItalic"),
            &[GenericFamily::Monospace],
        ),
        (
            "Segoe UI",
            fonts!("Selawik-Light", "Selawik-Semilight", "Selawik-Regular", "Selawik-Semibold", "Selawik-Bold"),
            &[GenericFamily::SystemUi],
        ),
    ];

    pub fn context() -> FontContext {
        // The system's fonts still serve other names and scripts ours lack.
        let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts: true });
        // Blitz adds its list-marker font only to a context it makes itself.
        collection.register_fonts(Blob::new(Arc::new(blitz_dom::BULLET_FONT) as _), None);
        for (family, faces, generics) in FAMILIES {
            for face in *faces {
                let named = FontInfoOverride { family_name: Some(family), ..Default::default() };
                collection.register_fonts(Blob::new(Arc::new(*face) as _), Some(named));
            }
            let id = collection.family_id(family);
            for &generic in *generics {
                collection.set_generic_families(generic, id.into_iter());
            }
        }
        FontContext { collection, source_cache: SourceCache::new_shared() }
    }
}
