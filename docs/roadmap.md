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
- Turn a sample file or pasted example into a proposed work card. Add plain-English schedule choices and keep the result preview and approval steps.
- Bundle role packs that can be tried with sample data. Share them in one validated file that excludes credentials and private work.
- Add usage estimates and spending limits once providers report comparable usage. Add messaging and voice after the connector vault supports scoped permissions.

### Research from the January feature swarm

- **Make the first task easy.** Offer agent-specific starter tasks, actionable wait and error messages, and quiet controls for routines. Research: [OpenMausBot releases](https://github.com/milind-soni/OpenMausBot/releases), [OpenBot releases](https://github.com/openbot-hub/openbot/releases), and [Syka Code releases](https://github.com/Syka-Code/syka-code/releases).
- **Make work easy to follow.** Add a local activity log, a single approval badge across app surfaces, and a short plan with progress for multi-step jobs. Research: [Seira releases](https://github.com/seira-bot/seira/releases), [Grok Bot changelog](https://grok.com/product/bot/changelog), and [Muse permissions](https://www.meta.com/help/superintelligence/1385290430137537/).
- **Make results easier to reuse.** Add a local file viewer, shareable result previews, and installable role packs with a preview before import. Keep each write step behind approval as these features are added.

This is a record of product ideas. Implementation uses OpenKAIT's own code, interface, and assets.
