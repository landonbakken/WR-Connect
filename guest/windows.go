package main

import (
	"errors"
	"io"
	"log"
	"os"
	"strings"
	"unsafe"

	"golang.org/x/sys/windows"
	"tailscale.com/envknob"
)

// closeOff keeps out what this computer could slip in, and keeps in what Tailscale's code could say.
func closeOff() error {
	// Go loads its DLLs from System32 only. This is for those that Windows loads on its own later.
	if err := windows.SetDefaultDllDirectories(windows.LOAD_LIBRARY_SEARCH_SYSTEM32); err != nil {
		return err
	}
	// Go's own last words when it crashes go to these handles too.
	nothing, err := os.OpenFile(os.DevNull, os.O_RDWR, 0)
	if err != nil {
		return err
	}
	os.Stdout, os.Stderr = nothing, nothing
	log.SetOutput(io.Discard)
	for _, which := range []uint32{windows.STD_OUTPUT_HANDLE, windows.STD_ERROR_HANDLE} {
		if err := windows.SetStdHandle(which, windows.Handle(nothing.Fd())); err != nil {
			return err
		}
	}
	// Variables meant for Tailscale's own programs could name other servers, keys or files here.
	for _, pair := range os.Environ() {
		name, _, _ := strings.Cut(pair, "=")
		if upper := strings.ToUpper(name); strings.HasPrefix(upper, "TS_") || strings.HasPrefix(upper, "TSNET_") {
			envknob.Setenv(upper, "")
		}
	}
	os.Unsetenv("SSLKEYLOGFILE")
	envknob.SetNoLogsNoSupport()
	return nil
}

// makePrivate makes the folder, or takes over an existing one, so that only this user, administrators
// and Windows itself may open it and what is in it. Go's file modes do not do that on Windows.
func makePrivate(folder string) error {
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return err
	}
	rights := "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;" + user.User.Sid.String() + ")"
	private, err := windows.SecurityDescriptorFromString(rights)
	if err != nil {
		return err
	}
	name, err := windows.UTF16PtrFromString(folder)
	if err != nil {
		return err
	}
	attributes := windows.SecurityAttributes{SecurityDescriptor: private}
	attributes.Length = uint32(unsafe.Sizeof(attributes))
	err = windows.CreateDirectory(name, &attributes)
	if !errors.Is(err, windows.ERROR_ALREADY_EXISTS) {
		return err
	}
	// Not a link to somewhere else.
	if is, err := os.Lstat(folder); err != nil || !is.IsDir() {
		return errors.New("not a folder")
	}
	if ok, err := ownedBy(folder, user.User.Sid); err != nil || !ok {
		return errors.New("the folder of somebody else")
	}
	list, _, err := private.DACL()
	if err != nil {
		return err
	}
	return windows.SetNamedSecurityInfo(folder, windows.SE_FILE_OBJECT,
		windows.DACL_SECURITY_INFORMATION|windows.PROTECTED_DACL_SECURITY_INFORMATION, nil, nil, list, nil)
}

// ownedBy says whether the owner, who may always change the rights, is this user, an administrator or
// Windows itself.
func ownedBy(folder string, user *windows.SID) (bool, error) {
	found, err := windows.GetNamedSecurityInfo(folder, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION)
	if err != nil {
		return false, err
	}
	owner, _, err := found.Owner()
	if err != nil || owner == nil {
		return false, err
	}
	return owner.Equals(user) || owner.IsWellKnown(windows.WinBuiltinAdministratorsSid) ||
		owner.IsWellKnown(windows.WinLocalSystemSid), nil
}
