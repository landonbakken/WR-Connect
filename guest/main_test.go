package main

import (
	"bytes"
	"encoding/binary"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/windows"
)

const goodStart = `{"folder":"C:\\Users\\Public\\guest","host":"100.64.0.1","port":47850,"auth_key":"tskey-auth-kSecret-Made1Up"}`

func TestInput(t *testing.T) {
	for _, good := range []string{goodStart, strings.Replace(goodStart, `,"auth_key":"tskey-auth-kSecret-Made1Up"`, "", 1)} {
		if _, err := readStart([]byte(good)); err != nil {
			t.Error("refused", good)
		}
	}
	for _, change := range [][2]string{
		{`"100.64.0.1"`, `"8.8.8.8"`}, {`"100.64.0.1"`, `"100.128.0.1"`}, {`"100.64.0.1"`, `"host"`},
		{`"100.64.0.1"`, `"::ffff:100.64.0.1"`}, {`"100.64.0.1"`, `"fd7a:115c:a1e0::1"`}, {`"100.64.0.1"`, `null`},
		{`47850`, `0`}, {`47850`, `65536`}, {`47850`, `-1`}, {`47850`, `"47850"`},
		{`tskey-auth-`, `tskey-client-`}, {`tskey-auth-`, `file:tskey-auth-`}, {`Made1Up`, `Made\n1Up`},
		{`C:\\Users\\Public\\guest`, ``}, {`C:\\Users\\Public\\guest`, `guest`}, {`C:\\Users\\Public\\guest`, `C:\\`},
		{`C:\\Users\\Public\\guest`, `C:guest`}, {`C:\\Users\\Public`, `C:\\Users\\..`},
		{`C:\\Users\\Public`, `\\\\server\\share`}, {`C:\\Users\\Public`, `\\\\?\\C:\\Users`}, {`guest`, `guest:stream`},
		{`"port"`, `"exit_node":true,"port"`}, {`Up"}`, `Up"} {}`}, {`Up"}`, `Up"`},
	} {
		if bad := strings.Replace(goodStart, change[0], change[1], 1); bad == goodStart {
			t.Error("not changed", change)
		} else if _, err := readStart([]byte(bad)); err == nil || err.Error() != "bad input" {
			t.Error("not refused", bad, err)
		}
	}
	for _, bad := range []string{``, `{}`, `[]`, `null`, `{"client":0}`, `{"client":70000}`, `{"client":5,"host":"100.64.0.2"}`} {
		if _, err := readClient([]byte(bad)); err == nil {
			t.Error("not refused", bad)
		}
	}
}

func listen(t *testing.T) *net.UDPConn {
	t.Helper()
	c, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	c.SetReadBuffer(4 << 20)
	c.SetWriteBuffer(4 << 20)
	c.SetReadDeadline(time.Now().Add(20 * time.Second))
	t.Cleanup(func() { c.Close() })
	return c
}

func portOf(c *net.UDPConn) uint32 { return uint32(c.LocalAddr().(*net.UDPAddr).Port) }

func TestRelay(t *testing.T) {
	host := listen(t)
	side, err := net.DialUDP("udp4", nil, host.LocalAddr().(*net.UDPAddr))
	if err != nil {
		t.Fatal(err)
	}
	side.SetReadBuffer(4 << 20)
	r, err := newRelay()
	if err != nil {
		t.Fatal(err)
	}
	ended := make(chan bool)
	go func() { r.run(side); close(ended) }()
	first, second, stranger := listen(t), listen(t), listen(t)
	relay := &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1), Port: int(r.port())}
	hostGets := func(want string) {
		t.Helper()
		buf := make([]byte, maxPacket)
		if n, err := host.Read(buf); err != nil || string(buf[:n]) != want {
			t.Fatalf("the host got %q, %v, not %q", buf[:n], err, want)
		}
	}

	stranger.WriteTo([]byte("before any client"), relay)
	time.Sleep(50 * time.Millisecond)
	r.client.Store(portOf(first))
	stranger.WriteTo([]byte("stranger"), relay)
	first.WriteTo([]byte("first"), relay)
	hostGets("first")

	// Bursts of 200 packets of 1232 bytes, about 80 Mbps: all must arrive, in order.
	const bursts, each = 50, 200
	go func() {
		p := make([]byte, 1232)
		for i := range bursts * each {
			binary.LittleEndian.PutUint32(p, uint32(i))
			host.WriteTo(p, side.LocalAddr())
			if i%each == each-1 {
				time.Sleep(20 * time.Millisecond)
			}
		}
	}()
	buf := make([]byte, maxPacket)
	for i := range bursts * each {
		n, err := first.Read(buf)
		if err != nil || n != 1232 || binary.LittleEndian.Uint32(buf) != uint32(i) {
			t.Fatalf("packet %d: %v, %d bytes, dropped %d", i, err, n, r.dropped.Load())
		}
	}

	// A new client takes over, though the old one still sends.
	r.client.Store(portOf(second))
	first.WriteTo([]byte("old"), relay)
	second.WriteTo([]byte("second"), relay)
	hostGets("second")
	host.WriteTo([]byte("answer"), side.LocalAddr())
	if n, err := second.Read(buf); err != nil || string(buf[:n]) != "answer" {
		t.Fatal("the new client got", string(buf[:n]), err)
	}

	r.local.Close()
	side.Close()
	select {
	case <-ended:
	case <-time.After(5 * time.Second):
		t.Fatal("still running")
	}
}

func TestPrivateFolder(t *testing.T) {
	folder := filepath.Join(t.TempDir(), "guest")
	for range 2 { // A new one, then an existing one.
		if err := makePrivate(folder); err != nil {
			t.Fatal(err)
		}
		file := filepath.Join(folder, "file")
		if err := os.WriteFile(file, nil, 0o666); err != nil {
			t.Fatal(err)
		}
		checkPrivate(t, folder)
		checkPrivate(t, file)
	}
	if makePrivate(filepath.Join(folder, "file")) == nil {
		t.Error("took a file for a folder")
	}
	// Windows' own folder belongs to its installer. It is only looked at here.
	user, _ := windows.GetCurrentProcessToken().GetTokenUser()
	system, _ := windows.GetSystemDirectory()
	if ok, err := ownedBy(system, user.User.Sid); ok || err != nil {
		t.Error("took the folder of somebody else", err)
	}
}

// Whatever fails, nothing is said but a code.
func TestRefusals(t *testing.T) {
	for text, want := range map[string]string{
		"invalid key: API key kSecret not valid":              keyRefused,
		"auth key already used":                               keyRefused,
		"node registration rate limited; will retry after 5s": "",
		"requested tags are not permitted":                    internal,
	} {
		if got := refusal(text, true); got != want {
			t.Error(text, got)
		}
	}
	for _, line := range []string{"nonsense", goodStart + "x", strings.Repeat("a", 3*maxLine)} {
		p := startProgram(t, "http://127.0.0.1:1", line)
		p.expect(`{"state":"failed","why":"input"}`)
		p.expectEnd()
	}
	var out bytes.Buffer
	(&speaker{out: &out}).say(said{State: "ready", Port: 5})
	(&speaker{out: &out}).say(said{Route: "direct"})
	if out.String() != "{\"state\":\"ready\",\"port\":5}\n{\"route\":\"direct\"}\n" {
		t.Error(out.String())
	}
}
