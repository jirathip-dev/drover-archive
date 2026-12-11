use std::net::TcpStream;

/// The one way the page's server reaches drover: the API behind a door (in process until S4).
pub trait Engine: Sync {
    fn ask(&self, req: &str) -> Vec<u8>;
    fn follow(&self, req: &str, to: &mut TcpStream) -> std::io::Result<()>;
    fn shed(&self);
    fn settled(&self) -> bool;
    fn close(&self);
    fn done(&self);
}
