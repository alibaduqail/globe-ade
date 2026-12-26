# Thread groups and split views

Drag one thread onto another in the same sidebar. The target opens on the left and the dragged thread on the right. While a thread is over a row, the row says whether dropping will split, add or swap. **Open in split view** in the right-click menu does the same without a drag. Drop a third row onto the group to append it, or drag between members to swap positions. Escape cancels the drag.

Option-Command-Left and -Right (`key cmd-alt-left`, Ctrl+Alt on Linux) move the focus between panes and stop at the ends. The pane with the keyboard has a line in the colour of the space at its top (`pane-in-front`), and only its request names ⌘↩ and ⌘D.

Choose another thread, then click a member to reopen the group in its saved order. Each pane keeps its chat, changes, terminal or files. Clicking a member scrolls it into view in a narrow window. A group appears under Pinned if any member is pinned. Use × to take a member out, or **Close split view** to keep the left thread in view and separate the rest. Settling a member removes it from the group. Groups of one dissolve.

The space remembers group membership and pane order by saved thread ID. The draft of a new thread survives a restart. So do unsent text and queued messages in every thread, and the queue is paused. Running processes do not.

To pair a tool with its own chat, open the tool and choose Split. Expand gives the tool the full pane again. Chat hides the tool. Escape in the tool moves to the prompt and keeps the split. Below 849 points of width for the two, the tool is alone and **Split** isn't offered. Make the window wide again and the chat is back, with its draft.

Run `cargo test --locked -p globe --lib -- groups::tests shell::tests::split command_bar_targets`. For drag tests press the center of `thread-1`, move the pointer with the left button held, then release over `thread-0`. Check `thread-drag`, `thread-group-0`, `thread-pane-0`, `thread-pane-1`, `detach-thread-1`, `swap-panes`, `close-split`, `drop-hint-1` and `tool-split`. Verify the drafts in the panes, not just their bounds.
