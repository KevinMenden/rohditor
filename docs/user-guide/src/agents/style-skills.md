# Style skills

A style skill is a named look that an AI agent can give to your photos. It holds the settings of the
look, instructions for the agent, and a few before and after images.

## Make one from your photos

1. Edit one to four photos in the look you want.
2. Open the [Agent panel](agent-panel.md), or [connect an outside agent](mcp-server.md).
3. Ask for the style, for example: *Make a style called warm-film from these three photos.*

The agent reads your edits, works out what the photos share and saves the average of their settings.
White balance, crop and masks stay out unless you ask for them.

## Use one

Ask the agent, for example: *Give today's photos my warm-film style.* It applies the look, then
corrects each photo on its own, such as its exposure.

## Tips

- Choose photos that clearly share a look. If they differ a lot, the average fits none of them.
- A style is a folder in `style-skills`, inside Rohditor's configuration folder. Edit its `SKILL.md`
  to change the instructions, or delete the folder to remove the style.
- An existing style is never replaced. Delete the old one first, or use a new name.
- To share a style, put its folder in a plugin's preset pack. Its example images show your photos, so
  look at them before you share it.
- Styles from plugins bring their own instructions for the agent. Only install plugins you trust.
