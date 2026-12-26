// The few Windows calls that PowerShell cannot make itself. Written for the C# compiler inside
// Windows (C# 5).
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace WrConnectTest
{
    public static class Native
    {
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern IntPtr OpenProcess(uint access, bool inherit, int id);
        [DllImport("ntdll.dll")]
        static extern int NtSuspendProcess(IntPtr process);
        [DllImport("kernel32.dll")]
        static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr security,
            uint creation, uint flags, IntPtr template);
        [DllImport("advapi32.dll", SetLastError = true)]
        static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
        [DllImport("advapi32.dll", SetLastError = true)]
        static extern bool GetTokenInformation(IntPtr token, int kind, IntPtr buffer, int size, out int used);
        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool LookupPrivilegeNameW(string system, IntPtr luid, StringBuilder name, ref int size);
        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool LogonUserW(string user, string domain, string password, int type, int provider, out IntPtr token);

        static void Need(bool worked, string what)
        {
            if (!worked)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), what + ": " + new Win32Exception().Message);
            }
        }

        static T Read<T>(IntPtr token, int kind, Func<IntPtr, T> read)
        {
            int size;
            GetTokenInformation(token, kind, IntPtr.Zero, 0, out size);
            var buffer = Marshal.AllocHGlobal(size);
            try
            {
                Need(GetTokenInformation(token, kind, buffer, size, out size), "reading a token");
                return read(buffer);
            }
            finally
            {
                Marshal.FreeHGlobal(buffer);
            }
        }

        // The rights of a running program: "account S-1-5-19, integrity S-1-16-4096, privileges a b".
        // It then stands still, like a program that hangs. It can still be ended.
        public static void Suspend(int id)
        {
            var process = OpenProcess(0x0800, false, id);
            if (process == IntPtr.Zero) throw new Win32Exception();
            var status = NtSuspendProcess(process);
            CloseHandle(process);
            if (status != 0) throw new InvalidOperationException("It could not be suspended: 0x" + status.ToString("x"));
        }

        public static string DescribeProcess(int id)
        {
            var process = OpenProcess(0x1000, false, id);
            Need(process != IntPtr.Zero, "opening process " + id);
            IntPtr token;
            try
            {
                Need(OpenProcessToken(process, 8, out token), "opening the token of process " + id);
            }
            finally
            {
                CloseHandle(process);
            }
            try
            {
                // Both structures start with a pointer to the SID.
                Func<IntPtr, string> sid = at => new SecurityIdentifier(Marshal.ReadIntPtr(at)).Value;
                var names = Read(token, 3, at =>
                {
                    var found = new List<string>();
                    for (var i = 0; i < Marshal.ReadInt32(at); i++)
                    {
                        var name = new StringBuilder(100);
                        var length = name.Capacity;
                        Need(LookupPrivilegeNameW(null, IntPtr.Add(at, 4 + 12 * i), name, ref length), "naming a privilege");
                        found.Add(name.ToString());
                    }
                    found.Sort();
                    return string.Join(" ", found.ToArray());
                });
                return "account " + Read(token, 1, sid) + ", integrity " + Read(token, 25, sid) + ", privileges " + names;
            }
            finally
            {
                CloseHandle(token);
            }
        }

        // Keeps a folder open so that it cannot be renamed or deleted, until it is disposed.
        public static SafeFileHandle HoldFolder(string path)
        {
            var handle = CreateFileW(path, 1, 3, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero);
            Need(!handle.IsInvalid, "opening " + path);
            return handle;
        }

        // Tries something as another local user: "allowed", or the kind of error.
        public static string TryAs(string user, string password, string action, string path)
        {
            IntPtr token;
            // An interactive logon, so that the attempts have the rights of somebody sitting at
            // the PC, which include more than those of a network logon. It needs no profile.
            Need(LogonUserW(user, ".", password, 2, 0, out token), "signing in " + user);
            try
            {
                using (WindowsIdentity.Impersonate(token))
                {
                    try
                    {
                        Do(action, path);
                        return "allowed";
                    }
                    catch (UnauthorizedAccessException)
                    {
                        return "denied";
                    }
                    // Moving a folder reports "access denied" as this kind of error.
                    catch (IOException e)
                    {
                        return (e.HResult & 0xFFFF) == 5 ? "denied" : "IOException: " + e.Message;
                    }
                    catch (Exception e)
                    {
                        return e.GetType().Name + ": " + e.Message;
                    }
                }
            }
            finally
            {
                CloseHandle(token);
            }
        }

        static void Do(string action, string path)
        {
            switch (action)
            {
                case "add a file to":
                    File.WriteAllText(Path.Combine(path, "planted.txt"), "x");
                    break;
                case "add a folder to":
                    Directory.CreateDirectory(Path.Combine(path, "planted"));
                    break;
                case "write to":
                    File.Open(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete).Dispose();
                    break;
                case "rename":
                    if (Directory.Exists(path)) { Directory.Move(path, path + ".moved"); }
                    else { File.Move(path, path + ".moved"); }
                    break;
                case "read":
                    File.Open(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete).Dispose();
                    break;
                case "list":
                    Directory.GetFileSystemEntries(path);
                    break;
                default:
                    throw new ArgumentException("unknown action " + action);
            }
        }
    }
}
