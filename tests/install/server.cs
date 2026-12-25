// The update server of the install test. It answers like GitHub: "latest" goes to a tag, and the
// tag goes to another server, which has the file. mode.txt in the site folder makes it misbehave,
// and is read again for every file:
//   (empty)            works
//   slow <file> <n>    sends n bytes a second
//   stall <file>       sends half, then nothing
//   cut <file>         promises everything, sends half and hangs up
//   short <file>       promises and sends half
//   plain <file>       sends the caller on to http instead of https
//   huge <file>        sends far too much
// <file> is a release file's name. Written for the C# compiler inside Windows (C# 5).
using System;
using System.IO;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading;

namespace WrConnectTest
{
    public static class Server
    {
        const string Releases = "/landonbakken/WR-Connect/releases/";
        static readonly object Lock = new object();
        static string site, log;
        static int first;
        static X509Certificate2 certificate;

        // Serves on this PC only: "first" like github.com, "first + 1" like its file server, and
        // "first + 2" the same files without encryption, which nobody should ask for.
        public static void Run(string siteFolder, string pfx, int firstPort, string logFile)
        {
            site = siteFolder;
            log = logFile;
            first = firstPort;
            certificate = new X509Certificate2(pfx, "test");
            foreach (var address in new[] { IPAddress.Loopback, IPAddress.IPv6Loopback })
            {
                for (var number = 0; number < 3; number++)
                {
                    var listener = new TcpListener(address, firstPort + number);
                    listener.Start();
                    var role = number;
                    Start(() => { while (true) { Accept(listener, role); } });
                }
            }
            Note("ready", "", "");
            Thread.Sleep(Timeout.Infinite);
        }

        static void Start(ThreadStart work)
        {
            var thread = new Thread(work);
            thread.IsBackground = true;
            thread.Start();
        }

        static void Accept(TcpListener listener, int role)
        {
            var client = listener.AcceptTcpClient();
            Start(() =>
            {
                var what = "";
                try
                {
                    using (client)
                    {
                        client.ReceiveTimeout = 10000;
                        Stream stream = client.GetStream();
                        if (role < 2)
                        {
                            var secure = new SslStream(stream);
                            secure.AuthenticateAsServer(certificate, false, SslProtocols.Tls12, false);
                            stream = secure;
                        }
                        what = ReadPath(stream);
                        Note("asked", Name(role), what);
                        Answer(stream, role, what);
                        Note("sent", Name(role), what);
                    }
                }
                catch (Exception e)
                {
                    Note("broke", Name(role), what + " " + e.GetType().Name + ": " + e.Message);
                }
            });
        }

        static string Name(int role)
        {
            return new[] { "github", "files", "plain" }[role];
        }

        static void Note(string what, string role, string text)
        {
            var line = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss.fff") + "|" + what + "|" + role + "|"
                + text.Replace('\r', ' ').Replace('\n', ' ') + "\r\n";
            lock (Lock)
            {
                File.AppendAllText(log, line);
            }
        }

        // The path of a GET request. Reads up to the empty line after the headers.
        static string ReadPath(Stream stream)
        {
            var text = new StringBuilder();
            while (!text.ToString().EndsWith("\r\n\r\n"))
            {
                var next = stream.ReadByte();
                if (next < 0 || text.Length > 16384)
                {
                    throw new IOException("not a whole request");
                }
                text.Append((char)next);
            }
            var words = text.ToString().Split(' ');
            if (words[0] != "GET")
            {
                throw new IOException("not a GET request");
            }
            return words[1];
        }

        static void Answer(Stream stream, int role, string path)
        {
            if (role == 0)
            {
                var parts = path.StartsWith(Releases) ? path.Substring(Releases.Length).Split('/') : new string[0];
                if (parts.Length == 3 && parts[0] == "latest" && parts[1] == "download")
                {
                    var latest = Path.Combine(site, "latest.txt");
                    if (File.Exists(latest))
                    {
                        Redirect(stream, "https://localhost:" + first + Releases + "download/"
                            + File.ReadAllText(latest).Trim() + "/" + parts[2]);
                        return;
                    }
                }
                if (parts.Length == 3 && parts[0] == "download" && Find(parts[1], parts[2]) != null)
                {
                    var plain = Mode(parts[2])[0] == "plain";
                    Redirect(stream, (plain ? "http" : "https") + "://localhost:" + (first + (plain ? 2 : 1))
                        + "/" + parts[1] + "/" + parts[2] + "?signature=test%2Fonly&expires=1");
                    return;
                }
            }
            else
            {
                var parts = path.Split('?')[0].Split('/');
                var file = parts.Length == 3 ? Find(parts[1], parts[2]) : null;
                if (file != null)
                {
                    SendFile(stream, file, Mode(parts[2]));
                    return;
                }
            }
            Head(stream, "404 Not Found", 0, "");
        }

        // A file that was published, or null. Only plain names, so nothing else can be asked for.
        static string Find(string tag, string name)
        {
            foreach (var part in new[] { tag, name })
            {
                if (part.Length == 0 || part[0] == '.' || part.IndexOfAny(new[] { '\\', ':', '%' }) >= 0)
                {
                    return null;
                }
            }
            var path = Path.Combine(site, tag, name);
            return File.Exists(path) ? path : null;
        }

        // The words of mode.txt if they are about this file. The first word is then the fault.
        static string[] Mode(string name)
        {
            var file = Path.Combine(site, "mode.txt");
            var words = File.Exists(file) ? File.ReadAllText(file).Trim().Split(' ') : new string[0];
            return words.Length >= 2 && words[1] == name ? words : new[] { "" };
        }

        static void Redirect(Stream stream, string to)
        {
            Head(stream, "302 Found", 0, "Location: " + to + "\r\n");
        }

        static void Head(Stream stream, string status, long length, string more)
        {
            var text = "HTTP/1.1 " + status + "\r\nContent-Length: " + length + "\r\n" + more
                + "Connection: close\r\n\r\n";
            stream.Write(Encoding.ASCII.GetBytes(text), 0, text.Length);
            stream.Flush();
        }

        static void SendFile(Stream stream, string file, string[] mode)
        {
            var bytes = File.ReadAllBytes(file);
            var half = bytes.Length / 2;
            switch (mode[0])
            {
                case "slow":
                    Head(stream, "200 OK", bytes.Length, "");
                    var part = Math.Max(1, int.Parse(mode[2]) / 10);
                    for (var at = 0; at < bytes.Length; at += part)
                    {
                        stream.Write(bytes, at, Math.Min(part, bytes.Length - at));
                        stream.Flush();
                        Thread.Sleep(100);
                    }
                    break;
                case "stall":
                    Head(stream, "200 OK", bytes.Length, "");
                    stream.Write(bytes, 0, half);
                    stream.Flush();
                    // Until the caller gives up and hangs up.
                    stream.ReadTimeout = 300000;
                    stream.ReadByte();
                    break;
                case "cut":
                    Head(stream, "200 OK", bytes.Length, "");
                    stream.Write(bytes, 0, half);
                    stream.Flush();
                    break;
                case "short":
                    Head(stream, "200 OK", half, "");
                    stream.Write(bytes, 0, half);
                    stream.Flush();
                    break;
                case "huge":
                    Head(stream, "200 OK", 1L << 30, "");
                    var junk = new byte[65536];
                    for (var i = 0; i < 1 << 14; i++)
                    {
                        stream.Write(junk, 0, junk.Length);
                    }
                    break;
                default:
                    Head(stream, "200 OK", bytes.Length, "");
                    stream.Write(bytes, 0, bytes.Length);
                    stream.Flush();
                    break;
            }
        }
    }
}
