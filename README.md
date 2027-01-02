# OpenKAIT

Build, run, and share your own AI agents. OpenKAIT is a self-hosted, MIT-licensed workspace built with Rust.

## Windows desktop

Download the Windows build artifact from a successful GitHub Actions run, extract the ZIP, and open `openkait.exe`. The app uses Microsoft Edge WebView2. Install the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) if Windows does not already have it.

OpenKAIT starts a local server and offers a sample job on first launch. No model or API key is needed for the sample. From the workspace, choose **Organize PDFs** to try it without a model or API key. **Try with sample files** creates three sample PDFs and shows the copies grouped by modification month. To try your own files, choose an input folder and a separate output folder, then click **Organize my PDFs**. The job runs once per click. It keeps the originals and skips any output files that already exist.

To chat, open **Model setup** and enter your model ID and an API key if your provider requires one. The default base URL is OpenAI. For Ollama, open **Provider settings** and use `http://127.0.0.1:11434/v1` and the name of an installed model. Use **Agents** to switch profiles or edit their instructions.

Use the **Chats** sidebar to start or find a conversation. While a tool is waiting for approval, its chat moves to the top. On narrow screens, open the sidebar with **Chats** in the top bar.

### Use tools from chat

With a model that supports function calling, ask **“Organize some sample PDFs.”** Choose **Use sample files**, or select source and output folders and click **Approve & copy** in the Windows app. The receipt shows which files were copied. **Open folder** opens the recorded archive in Windows. You can also decline.

Models without function calling can still chat. Turn off **Allow the model to request tools** under **Model setup → Provider settings**.

Profiles, model connection settings, and completed chats are saved in `%LOCALAPPDATA%\OpenKAIT\workspace.sqlite3`. The API key stays in the current window and is sent to the configured model provider with each chat request. Hosted model providers can incur usage charges.

### Jobs and routines

Open **Jobs** to try Organize PDFs, Admin Sales, or Daily Summary with sample data. **Try once** runs the sample immediately and saves its result in run history. Choose **Daily** or **Weekly** and **Turn on** to queue an approval every 24 hours or 7 days while OpenKAIT is running. A scheduled job executes only when you select **Approve & run**. An overdue schedule creates one approval when the app next runs.

Choose **Every weekday at 08:00** to get the approval request at 08:00 on this computer’s clock.

### Show an example

Open **Show an example**, choose or drop a CSV or plain text file (up to 200 KB), and describe the result, such as “Total Amount by Region, every weekday morning”. OpenKAIT fills in a work card that you can edit. **Try with sample** runs it on a copy and shows a receipt. You can turn on the routine once the sample works. Sample orders and sample notes are included.

This runs on your computer without a model or API key. It can add up or count rows in a table, grouped by one column, and list open to-dos in English notes. It declines requests it does not understand. Each run uses the copy you last provided. To work on newer data, choose **Use a newer file** on the approval card, then **Approve & run**. Copies are stored in the workspace database until you delete the job.

See the [roadmap](docs/roadmap.md) for future connector and template work.

## Development

Use stable Rust. On Windows, install the Microsoft C++ Build Tools with the **Desktop development with C++** workload. Run `cargo run` to open the desktop app. On Linux, `cargo run` prints a local URL for the shared UI. The URL grants access to your local session for the lifetime of the process.

The Axum server serves both the API and the UI. Windows embeds that same UI in a Wry WebView2 window. The current server is local and single-user. Browser hosting on a public domain is a later milestone.

## License

[MIT](LICENSE). You can use OpenKAIT for personal and commercial projects, including redistribution, while retaining the copyright and license notices.
