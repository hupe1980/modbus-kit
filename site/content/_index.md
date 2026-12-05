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
a = "Fill a Memory store, or implement the Handler trait for only the tables your device has, and serve it with TcpServer::bind(address)?.serve(&device). The server checks every request in the specification's order before your code runs."

[[extra.faq]]
q = "Why do I get strange float values?"
a = "The device uses another word order. A 32-bit value spans two registers, and devices disagree on their order: try WordOrder::Cdab (word swap) instead of the default Abcd."

[[extra.faq]]
q = "Is Modbus secure?"
a = "No. Modbus has no authentication and no encryption; anyone who reaches a device can read and write it. Keep it on a segmented network or behind a VPN. modbus-kit guarantees that hostile bytes never crash it and that a late or foreign reply is never taken for an answer."
+++
