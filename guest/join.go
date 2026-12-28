package main

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

const (
	// The name in the owner's console, which says nothing about this computer or its user.
	deviceName = "wr-guest"

	hostLimit = 15 * time.Second
	// How long the host may be missing in the list of devices.
	listLimit = 3 * time.Second
)

// Shorter in a test.
var joinLimit = 45 * time.Second

type guest struct {
	server *tsnet.Server
	local  *local.Client
	host   start
}

// join returns a guest that reaches the host, or why there is none.
func join(ctx context.Context, first start, control string) (*guest, string) {
	if err := makePrivate(first.Folder); err != nil {
		return nil, internal
	}
	// tsnet's own name for it.
	state := filepath.Join(first.Folder, "tailscaled.state")
	if err := settle(state); err != nil {
		return nil, internal
	}
	if !member(state) {
		if first.AuthKey == "" {
			return nil, keyRefused
		}
		g, why, _ := attempt(ctx, first, first.AuthKey, control)
		return g, why
	}
	g, why, known := attempt(ctx, first, "", control)
	// A new key joins again if the old state leads nowhere, and only then: it works just once.
	if why == "" || first.AuthKey == "" || !(why == removed || why == noHost && !known) {
		return g, why
	}
	// The old membership may still be good, as when the owner's rules hide the host by mistake. So it is
	// only set aside until the key has worked.
	g.close()
	if err := os.Rename(state, state+aside); err != nil {
		return nil, internal
	}
	g, why, _ = attempt(ctx, first, first.AuthKey, control)
	if why == "" {
		os.Remove(state + aside) // If this fails, the next start does it.
		return g, ""
	}
	g.close()
	if err := settle(state); err != nil {
		return nil, internal // The next start tries again.
	}
	return nil, why
}

// aside ends the name of the old state while a new key is tried.
const aside = ".old"

// settle ends the trying of a new key, also one that a killed program left: the new state stays if it
// is of a member, and else the old one comes back.
func settle(state string) error {
	if _, err := os.Stat(state + aside); errors.Is(err, os.ErrNotExist) {
		return nil
	} else if err != nil {
		return err
	}
	if member(state) {
		return os.Remove(state + aside)
	}
	return os.Rename(state+aside, state)
}

// member says whether this state has ever joined a tailnet: tsnet saves a profile only then.
func member(state string) bool {
	text, err := os.ReadFile(state)
	if err != nil {
		return false
	}
	var all map[ipn.StateKey][]byte
	var profiles map[string]json.RawMessage
	return json.Unmarshal(text, &all) == nil &&
		json.Unmarshal(all[ipn.KnownProfilesStateKey], &profiles) == nil && len(profiles) > 0
}

// close waits until the state is no longer written, which is so well before the limit.
func (g *guest) close() {
	closed := make(chan struct{})
	go func() {
		g.server.Close()
		close(closed)
	}()
	select {
	case <-closed:
	case <-time.After(5 * time.Second):
	}
}

// attempt also says whether the host is in the list of devices.
func attempt(ctx context.Context, first start, key, control string) (g *guest, why string, known bool) {
	silent := func(string, ...any) {}
	g = &guest{host: first, server: &tsnet.Server{
		Dir: first.Folder, Hostname: deviceName, AuthKey: key, ControlURL: control,
		Logf: silent, UserLogf: silent,
	}}
	var err error
	if g.local, err = g.server.LocalClient(); err != nil {
		return g, internal, false
	}
	// Nothing comes in from the tailnet but answers, and no routes or names are taken from it.
	_, err = g.local.EditPrefs(ctx, &ipn.MaskedPrefs{
		Prefs:         ipn.Prefs{ShieldsUp: true},
		ShieldsUpSet:  true,
		RouteAllSet:   true,
		CorpDNSSet:    true,
		AutoUpdateSet: ipn.AutoUpdatePrefsMask{CheckSet: true, ApplySet: true},
	})
	if err != nil {
		return g, internal, false
	}
	if !g.server.Sys().NetMon.Get().InterfaceState().AnyInterfaceUp() {
		return g, noNetwork, false
	}
	if why := g.waitJoined(ctx, key != ""); why != "" {
		return g, why, false
	}
	known, reached := g.findHost(ctx)
	if !reached {
		return g, noHost, known
	}
	return g, "", true
}

func (g *guest) waitJoined(ctx context.Context, withKey bool) string {
	ctx, cancel := context.WithTimeout(ctx, joinLimit)
	defer cancel()
	watcher, err := g.local.WatchIPNBus(ctx, ipn.NotifyInitialState)
	if err != nil {
		return internal
	}
	defer watcher.Close()
	answered := false
	for {
		n, err := watcher.Next()
		switch {
		case err != nil && ctx.Err() == nil:
			return internal
		case err != nil && answered:
			return timeRanOut
		case err != nil:
			return noNetwork
		}
		if n.ErrMessage != nil {
			if why := refusal(*n.ErrMessage, withKey); why != "" {
				return why
			}
			answered = true
		}
		if n.State == nil {
			continue
		}
		switch *n.State {
		case ipn.Running:
			return ""
		case ipn.Starting:
			answered = true
		case ipn.NeedsMachineAuth:
			return notApproved
		case ipn.NeedsLogin:
			// With a key this is also the state before the key is used.
			if !withKey {
				return removed
			}
		}
	}
}

// refusal turns the text of Tailscale's servers into a code. Empty if it is worth waiting on.
func refusal(text string, withKey bool) string {
	text = strings.ToLower(text)
	switch {
	case strings.Contains(text, "rate limited"):
		return ""
	case strings.Contains(text, "key") && withKey:
		return keyRefused
	case strings.Contains(text, "key"):
		return removed // The device's own key.
	}
	return internal
}

// findHost asks the host for an answer, which also starts looking for a direct way to it.
func (g *guest) findHost(ctx context.Context) (known, reached bool) {
	began := time.Now()
	for time.Since(began) < hostLimit {
		known = g.peer(ctx) != nil
		if !known && time.Since(began) > listLimit {
			break
		}
		if known {
			once, cancel := context.WithTimeout(ctx, 3*time.Second)
			answer, err := g.local.Ping(once, g.host.Host, tailcfg.PingDisco)
			cancel()
			if err == nil && answer.Err == "" {
				return true, true
			}
		}
		time.Sleep(200 * time.Millisecond)
	}
	return known, false
}

func (g *guest) peer(ctx context.Context) *ipnstate.PeerStatus {
	status, err := g.local.Status(ctx)
	if err != nil {
		return nil
	}
	for _, peer := range status.Peer {
		for _, ip := range peer.TailscaleIPs {
			if ip == g.host.Host {
				return peer
			}
		}
	}
	return nil
}

// watchRoute says how packets reach the host, at first and whenever it changes.
func (g *guest) watchRoute(ctx context.Context, say func(string)) {
	last := ""
	for ; ; time.Sleep(3 * time.Second) {
		peer := g.peer(ctx)
		// Without packets there is no way to speak of.
		if peer == nil || peer.CurAddr == "" && time.Since(peer.LastWrite) > 10*time.Second {
			continue
		}
		route := "relayed"
		if peer.CurAddr != "" {
			route = "direct"
		}
		if route != last {
			say(route)
			last = route
		}
	}
}

// watchRemoved returns only when this device is no longer a part of the tailnet. Lost networks and
// sleep are left to tsnet, which recovers by itself.
func (g *guest) watchRemoved(ctx context.Context) string {
	for ; ; time.Sleep(time.Second) {
		watcher, err := g.local.WatchIPNBus(ctx, ipn.NotifyInitialState)
		if err != nil {
			continue
		}
		for {
			n, err := watcher.Next()
			if err != nil || n.ErrMessage != nil {
				break
			}
			if n.State != nil && *n.State == ipn.NeedsLogin {
				return removed
			}
		}
		watcher.Close()
	}
}
