```rust
use modbus_kit::server::{Memory, Served, Server};

let mut device = Memory::<0, 0, 100, 0>::new();
let mut server = Server::tcp();
let mut out = [0; modbus_kit::MAX_ADU];
# let bytes = [0, 1, 0, 0, 0, 6, 1, 0x03, 0, 0, 0, 2];
match server.receive(&bytes, &mut device, &mut out) {
    Served::Reply { consumed, len } => { /* send out[..len] */ }
    Served::NeedMore => { /* read more */ }
    _ => { /* see Served */ }
}
```
