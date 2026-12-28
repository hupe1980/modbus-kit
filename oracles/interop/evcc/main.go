// evcc's own Modbus client (util/modbus) against one Modbus/TCP Security device:
//
//	client HOST:PORT verified|insecure
//
// `verified` is evcc's `tls: true`: the device's certificate must chain to a root the
// system trusts and name HOST. evcc has no setting for a client certificate.
//
// Prints one line and exits 0 when a write and a read of it succeed, 1 otherwise.
package main

import (
	"context"
	"fmt"
	"os"
	"time"

	"github.com/evcc-io/evcc/util/modbus"
)

func main() {
	settings := modbus.Settings{ID: 1, URI: os.Args[1], TLS: true, Insecure: os.Args[2] == "insecure"}
	conn, err := settings.Connection(context.Background())
	if err == nil {
		conn.Timeout(5 * time.Second)
		err = exchange(conn)
	}
	if err != nil {
		fmt.Println("failed:", err)
		os.Exit(1)
	}
	fmt.Println("ok")
}

func exchange(conn *modbus.Connection) error {
	if _, err := conn.WriteMultipleRegisters(20, 2, []byte{0x12, 0x34, 0xAB, 0xCD}); err != nil {
		return err
	}
	b, err := conn.ReadHoldingRegisters(20, 2)
	if err != nil {
		return err
	}
	if fmt.Sprintf("%x", b) != "1234abcd" {
		return fmt.Errorf("read back %x", b)
	}
	return nil
}
