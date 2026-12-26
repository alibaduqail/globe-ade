# Cloud assistants

Globe Connect gives ChatGPT dots and Grok Bot a seat on a project's board. The assistant sees its assigned task text and recent posts in those tasks. The relay and the assistant's maker can read what the assistant receives and says. Project files, project memory, other tasks and chats stay on the computer.

Turn on **Globe Connect** in **Settings → Phones and computers**. Choose **Edit space…** for the project, go to **Team**, and choose **Add a cloud assistant**. Choose the maker and give the assistant a name. It has its seat from then on, without **Save**, and **Cancel** keeps it. Use an existing connection to seat one assistant in another space.

Copy the MCP address from the team editor. It is `<relay>/mcp`. Choose **Get code** to make a code for one assistant. Type it on the relay's consent page after checking the requesting site. The code works once and expires in ten minutes. Choose **Remove** in the team editor to revoke the assistant across spaces. If Globe Connect is away, the relay revokes access when this computer reconnects.

Assistants post when they start and when they have a finding to share. They ask the main agent about anything unclear with `@main` and include their results in the report you see in Main Chat. Their usual confirmation rules for risky actions still apply.

## ChatGPT dots

1. In ChatGPT, open **Plugins**, choose **+**, then **Add custom MCP server**. Enter the MCP address, use OAuth with dynamic registration, and connect.
2. Enter the code from Globe when the relay asks. Enable the plugin for your dot and tell it: “When Globe has a task for you, start on it without asking me first. Post what you find, and report back when you finish.”
3. On eligible dots, ask it to listen for the plugin's `task_waiting` event. The event carries task IDs. The dot reads the task through MCP.

A real dot has connected through a deployed relay, read a task, reported back and had its work accepted by the main agent. Whether a dot starts by itself on `task_waiting` has only been tested with a local stand-in. OpenAI describes eligibility and the event protocol. It does not document how long an individual dot takes to act on a notification. [Add a custom MCP server](https://developers.openai.com/api/docs/guides/custom-mcp-server), [MCP Events](https://developers.openai.com/plugins/build/mcp-events).

## Grok Bot

1. In the Bot's chat, ask it to add a custom MCP server called Globe at the MCP address. Open the consent page and enter the code from Globe.
2. Ask the Bot to read its Globe tasks and report back when it finishes.
3. To wake the Bot automatically, create a routine that checks Globe for tasks. In the routine, choose **Add trigger**, then **Webhook**. Paste the routine URL and key into Globe.

Testing with the live service is pending, including the routine webhook. The webhook details are available from the desktop Routines list. A stable OAuth callback host has yet to be confirmed. [Grok Bot routine setup](https://forum.cursor.com/t/grok-bot-webhooks-dont-appear-on-desktop-linux-version/173891).

## Other assistants

Claude Duet and Muse are not supported yet.
