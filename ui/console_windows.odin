package main

import "core:sys/windows"

foreign import kernel32 "system:Kernel32.lib"

@(default_calling_convention = "system")
foreign kernel32 {
	GetConsoleProcessList :: proc(list: [^]windows.DWORD, count: windows.DWORD) -> windows.DWORD ---
}

// Close the console window that Windows opens for a program started outside a terminal. This
// stays a console program so that a shell waits for it and sees what it prints.
leave_console :: proc() {
	list: [2]windows.DWORD
	if GetConsoleProcessList(raw_data(&list), len(list)) == 1 {
		windows.FreeConsole()
	}
}

// Whether a program started from here would get a console window of its own.
no_console :: proc() -> bool {
	return windows.GetConsoleWindow() == nil
}
