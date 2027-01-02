# OpenKAIT roadmap

OpenKAIT is an English-first, MIT-licensed Rust desktop app for people who want to pick a job, try it, and see the result. [Syka Code](https://github.com/Syka-Code/syka-code) is a reference for feature ideas. OpenKAIT implements its own design, text, assets, and code.

1. **Templates and a gallery.** Start with a bundled gallery and sample inputs. Later, let people share versioned job templates with examples and declared permissions.
2. **Scheduled routines.** Show each job as From, Task, Output, and When. A due routine appears in the approval queue while OpenKAIT is running. The schedule itself grants no permission to act.
3. **Proactive assistance.** Surface suggested follow-ups in the sidebar. Require explicit approval before sending, writing files, or acting in an external app.
4. **Connector vault.** Let users connect accounts once, choose which jobs can use each connection, and revoke access. Keep credentials in the OS credential store.
5. **Result widgets.** Give recurring jobs a compact result view with receipts, source links, and a route back to the job.
6. **Voice.** Explore voice input and readouts after the click-and-chat workflow is stable.

Out of scope are a coding-agent hub, Electron, and developer-first setup that requires users to manage terminals or write configuration. The Windows shell uses WebView2 and the Rust runtime owns scheduling, approvals, and local state.

## Design v2 follow-up for existing screens

Apply the single sidebar to the Inbox, Jobs and Routines views. Flatten the Inbox results, work card and run history, and replace status pills with short labels. Bring the same neutral palette to these views when revising their layout. Move Agents and Settings to full pages in the next slice, including provider presets and a System theme option.

## Next features for everyday work

- Extend the Morning Brief with an exact before-and-after preview. Add undo for copies the app can verify it created. Let people explicitly save a correction as an agent rule.
- Extend **Show an example** beyond table totals and to-do lists: let a connected model draft and run other tasks, read Excel and PDF files, and watch a folder for the newest file.
- Bundle role packs that can be tried with sample data. Share them in one validated file that excludes credentials and private work.
- Add usage estimates and spending limits once providers report comparable usage. Add messaging and voice after the connector vault supports scoped permissions.
