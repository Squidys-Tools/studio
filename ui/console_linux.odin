package main

// Only Windows gives a program a console window.
leave_console :: proc() {}

no_console :: proc() -> bool {
	return false
}
