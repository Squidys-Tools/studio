//! `project.list` in-process: which films and copies it finds, and what it says of a film
//! that does not load.

mod common;

use common::{Client, FILMS, session, temp_root};
use serde_json::{Value, json};

fn names<'a>(items: &'a Value, key: &str) -> Vec<&'a str> {
    items.as_array().unwrap().iter().map(|i| i[key].as_str().unwrap()).collect()
}

#[test]
fn it_lists_films_and_copies_and_pairs_them_by_name() {
    let root = temp_root("project");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("copies/inkling/index.html", "<p>inkling</p>");
    write("copies/inkling/part.html", "<p>not a copy of its own</p>");
    write("copies/animated.html", "<p>animated</p>");
    write("films/broken.film.json", "{");
    std::fs::copy(common::fixture(FILMS[0]), root.join("films/inkling-rain.film.json")).unwrap();
    write("page.html", "<p>not a copy</p>");
    for hidden in [".scratch", "node_modules/a", "target"] {
        write(&format!("{hidden}/x.film.json"), "{}");
    }

    let s = session(&root, api::standard());
    let list = Client::new(&s).ok("project.list", json!({}));

    let mut films: Vec<String> = FILMS.iter().map(|f| format!("films/{f}")).collect();
    films.extend(["films/broken.film.json".into(), "films/inkling-rain.film.json".into()]);
    films.sort();
    assert_eq!(names(&list["films"], "path"), films);
    assert_eq!(
        names(&list["copies"], "path"),
        ["copies/animated.html", "copies/inkling/index.html"]
    );
    assert_eq!(names(&list["copies"], "name"), ["animated", "inkling"]);

    let film = |name: &str| {
        let path = format!("films/{name}.film.json");
        list["films"].as_array().unwrap().iter().find(|f| f["path"] == path.as_str()).unwrap()
    };
    assert_eq!(film("inkling")["copy"], "copies/inkling/index.html");
    assert_eq!(film("inkling-rain")["copy"], "copies/inkling/index.html");
    assert_eq!(film("animated")["copy"], "copies/animated.html");
    assert!(film("copy-play").get("copy").is_none());
    assert!(film("inkling")["duration"].as_f64().unwrap() > 1.0);
    assert!(film("inkling").get("problem").is_none());
    assert_eq!(film("broken")["title"], "broken");
    assert!(film("broken")["problem"].is_string());

    let text = list["text"].as_str().unwrap();
    assert!(text.contains("copy copies/animated.html\n"), "{text}");
    assert!(text.contains("film films/broken.film.json does not load: "), "{text}");
}
