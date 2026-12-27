fn main() {
    #[cfg(target_os = "windows")]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/backtrail.ico");
        res.set("ProductName", "Backtrail");
        res.set(
            "FileDescription",
            "Backtrail — Restic/Rustic Backup Monitor & Browser",
        );
        res.set("OriginalFilename", "backtrail.exe");
        res.compile().expect("Failed to compile Windows icon resource");
    }
}
