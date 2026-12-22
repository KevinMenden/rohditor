# Custom agent

Use an agent that is not on the list in the [Agent panel](agent-panel.md). Any agent that speaks the
Agent Client Protocol (ACP) works.

![The Custom agent fields in the settings, filled in for an agent](../images/custom-agent.png)

## How to use it

1. Press <kbd>Ctrl</kbd>+<kbd>,</kbd> and open **Editing**.
2. Under **Custom agent**, enter the **Program**: its name, or the full path to it.
3. Fill in **Arguments** and **Environment** if the agent needs them. Its own documentation says how
   to start it with ACP.
4. In the Agent panel, choose **Custom agent**.

## Tips

- Separate arguments with spaces. Put one that contains spaces in double quotes.
- Write each environment variable on its own line, as `NAME=value`.
- The settings are saved as plain text. Do not put API keys there; set them in the environment that
  Rohditor starts in.
- A note below the fields says if the program is not found or something is not written correctly.
- After you change the command, choose **Custom agent** in the panel again. That starts a new thread.
