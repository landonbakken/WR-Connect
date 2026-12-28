package main

import (
	"errors"
	"net"
	"net/netip"
	"sync"
	"sync/atomic"
	"time"
)

// Larger than any packet of the tailnet, whose limit is 1280 bytes.
const maxPacket = 2048

// About a third of a second at 100 Mbps.
const maxQueue = 4096

type packet struct {
	n    int
	data [maxPacket]byte
}

// relay passes packets between one port of 127.0.0.1 and the host.
type relay struct {
	local *net.UDPConn
	// The only port of this computer that is listened and sent to. 0 at first.
	client  atomic.Uint32
	dropped atomic.Uint64
}

var localhost = netip.AddrFrom4([4]byte{127, 0, 0, 1})

func newRelay() (*relay, error) {
	local, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		return nil, err
	}
	local.SetReadBuffer(4 << 20)
	local.SetWriteBuffer(4 << 20)
	return &relay{local: local}, nil
}

func (r *relay) port() uint16 {
	return r.local.LocalAddr().(*net.UDPAddr).AddrPort().Port()
}

// run returns only when one side is closed.
func (r *relay) run(host net.Conn) {
	pool := sync.Pool{New: func() any { return new(packet) }}
	// The network stack of tsnet holds only about 25 packets, so they are taken out at once.
	queue := make(chan *packet, maxQueue)
	var both sync.WaitGroup
	both.Go(func() {
		defer close(queue)
		for {
			p := pool.Get().(*packet)
			n, err := host.Read(p.data[:])
			if err != nil {
				if closed(err) {
					return
				}
				continue
			}
			p.n = n
			select {
			case queue <- p:
			default:
				r.dropped.Add(1)
				pool.Put(p)
			}
		}
	})
	both.Go(func() {
		for p := range queue {
			if port := r.client.Load(); port != 0 {
				r.local.WriteToUDPAddrPort(p.data[:p.n], netip.AddrPortFrom(localhost, uint16(port)))
			}
			pool.Put(p)
		}
	})
	both.Go(func() {
		buf := make([]byte, maxPacket)
		for {
			n, from, err := r.local.ReadFromUDPAddrPort(buf)
			if err != nil {
				if closed(err) {
					return
				}
				continue
			}
			if from.Addr() == localhost && uint32(from.Port()) == r.client.Load() {
				host.Write(buf[:n])
			}
		}
	})
	both.Wait()
}

// closed says whether reading is over. Other errors pass: Windows and the tailnet report here that the
// other side is not listening just now, as when the host restarts.
func closed(err error) bool {
	if errors.Is(err, net.ErrClosed) {
		return true
	}
	time.Sleep(time.Millisecond)
	return false
}
