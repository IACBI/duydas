# 0109. Files dropped on the window

- Status: Accepted
- Date: 2026-12-27

## Context

Files can be chosen in the system's dialog and sent with a message (ADR 0108). Whoever has the file before them in the file manager wants to drag it into the conversation instead. Each system has its own way to tell a window of that.

## Decision

**The app says whether files can be dropped, and the system shows it.** `Context::take_files` turns it on and off, and `Event::FilesDropped` brings the files. While it is off, the pointer shows that nothing can be dropped, so nobody lets go of a file for nothing. That also holds for what is over the window already when it changes. The toolkit asks the app after each update (`App::takes_files`).

**In the app, files can be dropped wherever the button for them is there**: in a channel, for those who may write and send files, on a server that takes some, and not over the pages about the server. They go the same way as files from the dialog: they are looked at, stand above the field, and go with the next message. Nothing is sent by dropping it.

**Files are copied, never moved.** Every system is told so, and the file stays where it is.

- **Windows:** `DragAcceptFiles` and `WM_DROPFILES`. OLE's `IDropTarget` would also show a picture of what is dragged and take things without a path, but it needs a COM object of our own and OLE on the window's thread.
- **macOS:** the view is registered for addresses of files and implements `NSDraggingDestination`.
- **X11:** XDND version 5. Programs with version 3 or 4 work too, but do not hear whether the files were taken. The window waits up to a second for the files.
- **Wayland:** `wl_data_device`, which the clipboard uses already. What the window does not take is only destroyed once it leaves, as some compositors end a drag when its offer is destroyed, which would keep the user from dragging anything across the window. The window waits as long for the files as it does for a paste.

On Linux, files come as `text/uri-list`. What is no `file://` address is left out.

## Limits

- **There is no sign in the window itself** of where the files go. The system's pointer says that they can be dropped.
- **What has no path is not taken**: a picture out of a browser, or an attachment out of a mail program.
- **From an app in a sandbox on Linux** the paths can be ones that only that app has. The app says then that the file cannot be read. The portal for this (`org.freedesktop.portal.FileTransfer`) is not used.
- **While another program is slow to hand over its files, the window waits** on X11 and Wayland. If it takes longer than that, nothing comes of the drop, and the user has to drop the files again.
- **Names of files from a Mac have letters and marks apart**, `g` and `˘` for `ğ`, as macOS gives them, also from the dialog. They are sent that way.
- **If the app runs as administrator on Windows,** Windows keeps messages from the file manager away from it, so nothing can be dropped.

## How it was tested

- **Windows:** a real window that gets the message with paths as the system lays them out, one of them longer than 260 characters.
- **X11:** another connection plays the file manager against a real X server: few and many kinds of data, no files among them, a list without a file, a program that never hands over its files, and files that the window stops taking in the middle of the drag.
- **Wayland:** a virtual pointer drags files over a window on a real compositor (sway), also onto a window that takes none, that begins or stops to take some in the middle of the drag, and something that is no file. A drag that is not taken goes on until the button is let go.
- **macOS:** the view's methods with a real pasteboard, in CI. AppKit's own part, from the mouse to those methods, cannot be played.
- **The app, headless:** where files can be dropped, where not, and where the keys are afterwards.
- **Two independent reviews.** They found that a drag ended for all windows as soon as it came over one that takes nothing, on some Wayland compositors, that a change in the middle of a drag did not count, and an address without a path that could end the app on macOS.
- **Not tried by hand**: dragging from a real file manager.
