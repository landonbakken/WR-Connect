// wr-connect-guest joins the tailnet of a host by itself, without Tailscale installed, and passes UDP
// between the client on this computer and that host. The client starts it and talks with it in lines of
// JSON on stdin and stdout; see guest/README.md.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/netip"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"
)

// Why it failed. Nothing more is ever said, because Tailscale's own texts may hold addresses and names.
const (
	badInput    = "input"    // a line on stdin was refused
	keyRefused  = "key"      // the key was used, has expired or was withdrawn, or none was given
	removed     = "removed"  // no longer a member, so a new key is needed
	notApproved = "approval" // the owner must approve this device first
	noNetwork   = "network"  // Tailscale's servers cannot be reached
	noHost      = "host"     // the host is off, or this device may not reach it
	timeRanOut  = "time"     // Tailscale answered, but joining took too long
	internal    = "internal"
)

const maxLine = 4096

var (
	tailnet = netip.MustParsePrefix("100.64.0.0/10")
	authKey = regexp.MustCompile(`^tskey-auth-[A-Za-z0-9-]{1,200}$`)
)

// start is the first line on stdin.
type start struct {
	Folder  string     `json:"folder"`
	Host    netip.Addr `json:"host"`
	Port    uint16     `json:"port"`
	AuthKey string     `json:"auth_key"`
}

// client is every later line: the UDP port that the client sends from.
type client struct {
	Port uint16 `json:"client"`
}

var errInput = errors.New("bad input")

// read takes one object without unknown fields. Its errors say nothing about the input.
func read(line []byte, into any) error {
	d := json.NewDecoder(strings.NewReader(string(line)))
	d.DisallowUnknownFields()
	if d.Decode(into) != nil {
		return errInput
	}
	if _, err := d.Token(); err != io.EOF {
		return errInput
	}
	return nil
}

func readStart(line []byte) (s start, err error) {
	if err := read(line, &s); err != nil {
		return start{}, err
	}
	// Only a folder on a drive of this computer, so that the state never goes to another one.
	drive := filepath.VolumeName(s.Folder)
	ok := len(drive) == 2 && drive[1] == ':' && filepath.IsAbs(s.Folder) && filepath.Clean(s.Folder) == s.Folder &&
		len(s.Folder) > 3 && !strings.ContainsAny(s.Folder[2:], ":\x00") &&
		s.Host.Is4() && tailnet.Contains(s.Host) && s.Port != 0 &&
		(s.AuthKey == "" || authKey.MatchString(s.AuthKey))
	if !ok {
		return start{}, errInput
	}
	return s, nil
}

func readClient(line []byte) (uint16, error) {
	var c client
	if err := read(line, &c); err != nil || c.Port == 0 {
		return 0, errInput
	}
	return c.Port, nil
}

// said is one line on stdout.
type said struct {
	State string `json:"state,omitempty"`
	Port  uint16 `json:"port,omitempty"`
	Why   string `json:"why,omitempty"`
	Route string `json:"route,omitempty"`
}

type speaker struct {
	mu  sync.Mutex
	out io.Writer
}

func (s *speaker) say(what said) {
	s.mu.Lock()
	defer s.mu.Unlock()
	line, _ := json.Marshal(what)
	if _, err := s.out.Write(append(line, '\n')); err != nil {
		os.Exit(1) // The client has ended.
	}
}

func (s *speaker) fail(why string) {
	s.say(said{State: "failed", Why: why})
	os.Exit(1)
}

func main() {
	in, out := os.Stdin, os.Stdout
	if err := closeOff(); err != nil {
		(&speaker{out: out}).fail(internal)
	}
	run(in, out, "https://controlplane.tailscale.com")
}

// run ends the whole program, at the latest when `in` ends. Nothing needs to be put away then.
func run(in io.Reader, out io.Writer, control string) {
	s := &speaker{out: out}
	lines := bufio.NewScanner(in)
	lines.Buffer(make([]byte, maxLine), maxLine)
	next := func() []byte {
		if lines.Scan() {
			return lines.Bytes()
		}
		if errors.Is(lines.Err(), bufio.ErrTooLong) {
			s.fail(badInput)
		}
		os.Exit(0)
		return nil
	}
	first, err := readStart(next())
	if err != nil {
		s.fail(badInput)
	}
	r, err := newRelay()
	if err != nil {
		s.fail(internal)
	}
	go func() {
		for {
			port, err := readClient(next())
			if err != nil || port == r.port() {
				s.fail(badInput)
			}
			r.client.Store(uint32(port))
		}
	}()
	s.say(said{State: "joining"})
	ctx := context.Background()
	g, why := join(ctx, first, control)
	if why != "" {
		s.fail(why)
	}
	soon, cancel := context.WithTimeout(ctx, 10*time.Second)
	conn, err := g.server.Dial(soon, "udp", netip.AddrPortFrom(first.Host, first.Port).String())
	cancel()
	if err != nil {
		s.fail(internal)
	}
	go r.run(conn)
	s.say(said{State: "ready", Port: r.port()})
	go g.watchRoute(ctx, func(route string) { s.say(said{Route: route}) })
	s.fail(g.watchRemoved(ctx))
}
