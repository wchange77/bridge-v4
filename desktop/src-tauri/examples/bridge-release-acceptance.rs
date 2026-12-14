fn main() {
    let mut args = std::env::args_os().skip(1);
    let status = match (args.next(), args.next(), args.next()) {
        (Some(dir), Some(digest), None) => digest
            .to_str()
            .map(|sha| bridge_v4_desktop::acceptance::status(std::path::Path::new(&dir), sha)),
        _ => None,
    };
    println!("{}", status.unwrap_or("unavailable"));
}
