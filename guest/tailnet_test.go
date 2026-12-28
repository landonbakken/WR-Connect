package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/windows"
	"tailscale.com/derp/derpserver"
	"tailscale.com/envknob"
	"tailscale.com/net/netns"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/key"
)

const (
	controlVariable = "WR_GUEST_TEST_CONTROL"
	limitVariable   = "WR_GUEST_TEST_LIMIT"
	madeUpKey       = "tskey-auth-kSecret-Made1Up"
)

// stayLocal lets Tailscale's code open no port but on 127.0.0.1, so that Windows asks nothing. All
// packets then go through the made-up relay server.
func stayLocal() {
	envknob.Setenv("TS_DEBUG_ALWAYS_USE_DERP", "true")
	envknob.Setenv("TS_DISABLE_PORTMAPPER", "true")
	netns.SetEnabled(false)
}

// The test program is also the program under test, with a made-up server in place of Tailscale's.
func TestMain(m *testing.M) {
	if control := os.Getenv(controlVariable); control != "" {
		in, out := os.Stdin, os.Stdout
		if closeOff() != nil {
			os.Exit(3)
		}
		stayLocal()
		if limit, err := time.ParseDuration(os.Getenv(limitVariable)); err == nil {
			joinLimit = limit
		}
		run(in, out, control)
	}
	stayLocal()
	log.SetOutput(io.Discard)
	os.Exit(m.Run())
}

type program struct {
	t     *testing.T
	cmd   *exec.Cmd
	in    io.WriteCloser
	lines chan string
	err   bytes.Buffer
}

func startProgram(t *testing.T, control, first string, env ...string) *program {
	t.Helper()
	p := &program{t: t, cmd: exec.Command(os.Args[0]), lines: make(chan string, 100)}
	p.cmd.Env = append(append(os.Environ(), controlVariable+"="+control), env...)
	p.cmd.Stderr = &p.err
	p.in, _ = p.cmd.StdinPipe()
	out, _ := p.cmd.StdoutPipe()
	if err := p.cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { p.cmd.Process.Kill() })
	go func() {
		defer close(p.lines)
		for s := bufio.NewScanner(out); s.Scan(); {
			p.lines <- s.Text()
		}
	}()
	p.write(first)
	return p
}

func (p *program) write(line string) { fmt.Fprintln(p.in, line) }

func (p *program) line() string {
	p.t.Helper()
	select {
	case line := <-p.lines:
		return line
	case <-time.After(30 * time.Second):
		p.t.Fatal("no line")
		return ""
	}
}

func (p *program) expect(want string) {
	p.t.Helper()
	if got := p.line(); got != want {
		p.t.Fatalf("said %q, not %q", got, want)
	}
}

// expectEnd waits for the end, and checks that nothing else was said anywhere.
func (p *program) expectEnd() {
	p.t.Helper()
	if more := p.line(); more != "" {
		p.t.Fatalf("also said %q", more)
	}
	p.cmd.Wait()
	if p.err.Len() != 0 {
		p.t.Fatalf("said on stderr: %q", p.err.String())
	}
}

func checkPrivate(t *testing.T, path string) {
	t.Helper()
	found, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.DACL_SECURITY_INFORMATION)
	if err != nil {
		t.Fatal(err)
	}
	user, _ := windows.GetCurrentProcessToken().GetTokenUser()
	text := found.String()
	for _, part := range strings.Split(text, "(")[1:] {
		who := strings.TrimSuffix(part[strings.LastIndex(part, ";")+1:], ")")
		if who != "SY" && who != "BA" && who != user.User.Sid.String() {
			t.Errorf("%s may be opened by others: %s", path, text)
		}
	}
	if strings.Count(text, "(") != 3 {
		t.Errorf("%s has other rights: %s", path, text)
	}
}

// checkModules looks for DLLs that did not come from Windows' own folder.
func checkModules(t *testing.T, process uint32) {
	t.Helper()
	p, err := windows.OpenProcess(windows.PROCESS_QUERY_INFORMATION|windows.PROCESS_VM_READ, false, process)
	if err != nil {
		t.Fatal(err)
	}
	defer windows.CloseHandle(p)
	modules := make([]windows.Handle, 500)
	var size uint32
	if err := windows.EnumProcessModules(p, &modules[0], uint32(len(modules)*8), &size); err != nil {
		t.Fatal(err)
	}
	system, _ := windows.GetSystemDirectory()
	var names []string
	for _, module := range modules[:size/8] {
		name := make([]uint16, 1000)
		windows.GetModuleFileNameEx(p, module, &name[0], uint32(len(name)))
		path := windows.UTF16ToString(name)
		names = append(names, filepath.Base(path))
		if !strings.EqualFold(filepath.Dir(path), system) && !strings.EqualFold(filepath.Base(path), filepath.Base(os.Args[0])) {
			t.Error("loaded", path)
		}
	}
	t.Log("modules:", names)
}

// A made-up tailnet in this process, with Tailscale's own test server, a relay server and a host that
// sends every packet back.
func TestTailnet(t *testing.T) {
	quiet := func(string, ...any) {}
	relays := derpserver.New(key.NewNode(), quiet)
	t.Cleanup(func() { relays.Close() })
	derp := httptest.NewUnstartedServer(derpserver.Handler(relays))
	derp.Config.ErrorLog = nil
	derp.StartTLS()
	t.Cleanup(func() { derp.CloseClientConnections(); derp.Close() })
	control := &testcontrol.Server{
		Logf:           quiet,
		RequireAuthKey: madeUpKey,
		DERPMap: &tailcfg.DERPMap{Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
			RegionID: 1, RegionCode: "test", Nodes: []*tailcfg.DERPNode{{
				Name: "t1", RegionID: 1, HostName: "127.0.0.1", IPv4: "127.0.0.1", IPv6: "none", STUNPort: -1,
				DERPPort: derp.Listener.Addr().(*net.TCPAddr).Port, InsecureForTests: true,
			}},
		}}},
	}
	server := httptest.NewUnstartedServer(control)
	control.HTTPTestServer = server
	server.Start()
	t.Cleanup(func() { server.CloseClientConnections(); server.Close() })

	host := &tsnet.Server{Dir: t.TempDir(), Hostname: "host", AuthKey: madeUpKey, ControlURL: server.URL, Logf: quiet, UserLogf: quiet}
	// It is not closed: without its UDP sockets, closing waits for ever.
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	if _, err := host.Up(ctx); err != nil {
		t.Fatal(err)
	}
	address, _ := host.TailscaleIPs()
	echo, err := host.ListenPacket("udp", netip.AddrPortFrom(address, 47850).String())
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		buf := make([]byte, maxPacket)
		for {
			n, from, err := echo.ReadFrom(buf)
			if err != nil {
				return
			}
			echo.WriteTo(buf[:n], from)
		}
	}()

	folder := filepath.Join(t.TempDir(), "guest")
	first := func(folder, to, key string) string {
		line, _ := json.Marshal(start{Folder: folder, Host: netip.MustParseAddr(to), Port: 47850, AuthKey: key})
		return string(line)
	}
	works := func(key string) *program {
		t.Helper()
		p := startProgram(t, server.URL, first(folder, address.String(), key))
		p.expect(`{"state":"joining"}`)
		var ready said
		line := p.line()
		if json.Unmarshal([]byte(line), &ready); ready.State != "ready" || ready.Port == 0 {
			t.Fatal("not ready: ", line)
		}
		client := listen(t)
		p.write(fmt.Sprintf(`{"client":%d}`, portOf(client)))
		buf := make([]byte, maxPacket)
		for try := 0; ; try++ {
			client.WriteTo([]byte("hello"), &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1), Port: int(ready.Port)})
			client.SetReadDeadline(time.Now().Add(time.Second))
			if n, err := client.Read(buf); err == nil && string(buf[:n]) == "hello" {
				break
			} else if try == 10 {
				t.Fatal("nothing came back:", err)
			}
		}
		p.expect(`{"route":"relayed"}`)
		return p
	}

	// The first start, with the key. It is not kept, and what is kept is private.
	p := works(madeUpKey)
	checkModules(t, uint32(p.cmd.Process.Pid))
	files, _ := filepath.Glob(filepath.Join(folder, "*"))
	for _, file := range files {
		checkPrivate(t, file)
	}
	kept := map[string][]byte{}
	if text, err := os.ReadFile(filepath.Join(folder, "tailscaled.state")); err != nil || json.Unmarshal(text, &kept) != nil || len(kept) == 0 {
		t.Fatal("cannot read what is kept", err)
	}
	for name, value := range kept {
		if bytes.Contains(value, []byte("Made1Up")) {
			t.Error("the key is kept in", name)
		}
	}
	if len(files) != 1 {
		t.Error("more is kept than Tailscale's state:", files)
	}
	for _, node := range control.AllNodes() {
		if name := node.Hostinfo.Hostname(); name != "host" && name != deviceName {
			t.Error("the owner sees the name", name)
		}
	}
	p.in.Close()
	p.expectEnd()

	// A refused new key does not cost the old membership, nor does a program that ended while trying one.
	p = startProgram(t, server.URL, first(folder, "100.64.99.99", madeUpKey+"x"))
	p.expect(`{"state":"joining"}`)
	p.expect(`{"state":"failed","why":"key"}`)
	p.expectEnd()
	state := filepath.Join(folder, "tailscaled.state")
	if _, err := os.Stat(state + aside); err == nil || !member(state) {
		t.Fatal("the old state is not back")
	}
	if err := os.Rename(state, state+aside); err != nil {
		t.Fatal(err)
	}

	// Later starts need no key, and the owner can end them. This server would ask for the key each time.
	control.RequireAuthKey = ""
	p = works("")
	for _, node := range control.AllNodes() {
		if node.Hostinfo.Hostname() == deviceName {
			node.KeyExpiry = time.Now().Add(-time.Hour)
			control.UpdateNode(node)
		}
	}
	p.expect(`{"state":"failed","why":"removed"}`)
	p.expectEnd()

	// A new key lets it in again.
	control.RequireAuthKey = madeUpKey
	p = works(madeUpKey)
	if _, err := os.Stat(state + aside); err == nil {
		t.Error("the old state is still there")
	}
	p.in.Close()
	p.expectEnd()

	fails := func(why, line string, env ...string) {
		t.Helper()
		p := startProgram(t, server.URL, line, env...)
		p.expect(`{"state":"joining"}`)
		p.expect(`{"state":"failed","why":"` + why + `"}`)
		p.expectEnd()
	}
	other := func() string { return filepath.Join(t.TempDir(), "guest") }
	fails(keyRefused, first(other(), address.String(), madeUpKey+"x"))
	fails(keyRefused, first(other(), address.String(), ""))
	fails(noHost, first(other(), "100.64.99.99", madeUpKey))
	control.RequireMachineAuth = true
	fails(notApproved, first(other(), address.String(), madeUpKey))
	server.Config.Handler = http.NotFoundHandler()
	server.CloseClientConnections()
	fails(noNetwork, first(other(), address.String(), madeUpKey), limitVariable+"=3s")
}
