# OpenKAIT

Build, run, and share your own AI agents. OpenKAIT is a self-hosted, MIT-licensed workspace built with Rust.

## Windows desktop

Download the Windows build artifact from a successful GitHub Actions run, extract the ZIP, and open `openkait.exe`. The app uses Microsoft Edge WebView2. Install the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) if Windows does not already have it.

1. Open **Model connection**. Enter an OpenAI-compatible base URL, a model ID, and an API key if the provider requires one. For Ollama, use `http://127.0.0.1:11434/v1` and the name of an installed model.
2. Start with **Sales Admin** or create a profile with your own instructions.
3. Paste a sales inquiry to get a summary and draft reply for review.

OpenKAIT runs its server on the local computer while the app is open. Profiles and completed chats are saved in `%LOCALAPPDATA%\OpenKAIT\workspace.sqlite3`. The API key stays in the current window and is sent to the configured model provider with each chat request. Hosted model providers can incur usage charges.

## Development

Use stable Rust. On Windows, install the Microsoft C++ Build Tools with the **Desktop development with C++** workload. Run `cargo run` to open the desktop app. On Linux, `cargo run` prints a local URL for the shared UI. The URL grants access to your local session for the lifetime of the process.

The Axum server serves both the API and the UI. Windows embeds that same UI in a Wry WebView2 window. The current server is local and single-user. Browser hosting on a public domain is a later milestone.

## License

[MIT](LICENSE). You can use OpenKAIT for personal and commercial projects, including redistribution, while retaining the copyright and license notices.
