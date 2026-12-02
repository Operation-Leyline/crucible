fn main() {
    let server = crucible_build::model("../../models/server-stream").server();
    #[cfg(feature = "explorer")]
    let server = server.explorer();
    server.generate();
}
