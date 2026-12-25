# Cloud assistants

Globe Connect gives ChatGPT dots and Grok Bot a seat on a project's board. The assistant sees its assigned task text and recent posts in those tasks. The relay and the assistant's maker can read what the assistant receives and says. Project files, project memory, other tasks and chats stay on the computer.

The MCP address is `<relay>/mcp`. Globe makes a code for one assistant. Type it on the relay's consent page after checking the requesting site. The code works once and expires in ten minutes. Remove the assistant in Globe to end its access.

## ChatGPT dots

1. In ChatGPT, open **Plugins**, choose **+**, then **Add custom MCP server**. Enter the MCP address, use OAuth with dynamic registration, and connect.
2. Enter the code from Globe when the relay asks. Enable the plugin for your dot and ask it to check its Globe tasks and report back when it finishes.
3. On eligible dots, ask it to listen for the plugin's `task_waiting` event. The event carries task IDs. The dot reads the task through MCP.

Globe has tested this flow with a stand-in, not with the real service. OpenAI describes eligibility and the event protocol. It does not document how long an individual dot takes to act on a notification. [Add a custom MCP server](https://developers.openai.com/api/docs/guides/custom-mcp-server), [MCP Events](https://developers.openai.com/plugins/build/mcp-events).

## Grok Bot

1. In the Bot's chat, ask it to add a custom MCP server called Globe at the MCP address. Open the consent page and enter the code from Globe.
2. Ask the Bot to read its Globe tasks and report back when it finishes.
3. To wake the Bot automatically, create a routine that checks Globe for tasks. In the routine, choose **Add trigger**, then **Webhook**. Paste the routine URL and key into Globe.

This flow, including the routine webhook, has not been tried with the real service. The routine instructions document the URL and key. A stable OAuth callback host has yet to be confirmed. [Grok Bot webhook walkthrough](https://hookdeck.com/blog/using-hookdeck-with-grok-bot-reliable-webhook-triggers-for-your-ai-teammate).

## Other assistants

Claude Duet and Muse are not supported yet.
