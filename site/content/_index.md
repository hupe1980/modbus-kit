+++
title = "modbus-kit"
template = "index.html"

[[extra.faq]]
q = "How do I read Modbus registers in Rust?"
a = "Add modbus-kit, open a TcpClient with the device's address and unit, and call read_holding_registers(address, count). The address is the 0-based address on the wire: a manual's register 40001 is holding register 0."

[[extra.faq]]
q = "Does modbus-kit support Modbus RTU on RS-485?"
a = "Yes. RtuClient works over any Read + Write serial port, for example from the serialport crate, and over transparent serial gateways with RtuClient::over_tcp. It keeps the line timing and finds replies by content and CRC, so USB adapters that batch bytes do not break it."

[[extra.faq]]
q = "Can I use it with tokio or on a microcontroller?"
a = "Yes. The core never does I/O: the same Client and Server run under tokio, embassy or a bare-metal main loop. Without default features it needs no std and no allocator, has no dependencies, and its release build contains no panic path."

[[extra.faq]]
q = "How do I build a Modbus simulator or device?"
a = "Fill a Memory store, or implement the Handler trait for only the tables your device has, and serve it with TcpServer::bind(address)?.serve(&device), or on a serial port with RtuServer. The server checks every request in the specification's order before your code runs."

[[extra.faq]]
q = "Why do I get strange float values?"
a = "The device uses another word order. A 32-bit value spans two registers, and devices disagree on their order: try WordOrder::Cdab (word swap) instead of the default Abcd."

[[extra.faq]]
q = "Why does every Modbus request time out?"
a = "Usually the unit, the serial settings or the gateway kind. modbus-kit's timeout says whether bytes arrived: none means a silent line (wrong unit or address, Modbus disabled); a CRC mismatch or noise means a wrong baud rate, parity or wiring. with_trace shows every byte sent and received."

[[extra.faq]]
q = "Is there a tokio-modbus alternative without tokio?"
a = "modbus-kit has no dependencies and a sans-I/O core, so it runs under tokio, embassy, threads or bare metal, with blocking clients and servers for TCP and serial lines included. It is tested against tokio-modbus, libmodbus, pymodbus and five more as client and as server."

[[extra.faq]]
q = "How do I bridge Modbus TCP to RTU?"
a = "examples/gateway.rs forwards Modbus TCP requests to an RS-485 line or a transparent serial gateway in about sixty lines, answering exception 0B when a device stays silent."

[[extra.faq]]
q = "Does modbus-kit support Modbus TLS (Modbus/TCP Security, Secure SunSpec Modbus)?"
a = "Yes, without a dependency: build the TLS stream with rustls or native-tls and pass an opener to TcpClient::connect_with; the client reconnects through it. TcpServer::serve_with serves over TLS and asks your rule before each request, so a role may read but not write. Mutual TLS with the role certificate (OID 1.3.6.1.4.1.50316.802.1) is tested end to end."

[[extra.faq]]
q = "What happens when the connection drops or the device closes it?"
a = "TcpClient opens a new connection before the next request: after an error, when the device closed an idle connection, and after three timeouts without a byte. It closes the old connection first and never sends a request twice. RtuClient::open_with does the same for a serial port that failed."

[[extra.faq]]
q = "Is Modbus secure?"
a = "No. Modbus has no authentication and no encryption; anyone who reaches a device can read and write it. Keep it on a segmented network or behind a VPN, or use Modbus/TCP Security where devices offer it. modbus-kit guarantees that hostile bytes never crash it and, on TCP, that a late or foreign reply is never taken for an answer."
+++
