# Native plugin UI slots

Register a compiled client contribution with the existing `addComposerPillItem`
API. Use `hexu.slot.v1.<slot>.<key>` as its ID. Keys use ASCII letters, digits,
underscores, and hyphens. Keep each ID unique within the plugin.

```tsx
const remove = client.addComposerPillItem({
  id: "hexu.slot.v1.new_session.review",
  title: "Review options",
  Component: ReviewOptions,
});
```

| Slot | Placement |
| --- | --- |
| `message` | Below user and assistant messages in the transcript |
| `new_session` | Above the new-session composer |
| `model_selector` | Inside the new-session and active-session model pickers |

The host renders the same compiled component tree for each placement. Version 1
uses the existing plugin snapshot and action API. Message slots receive the
ordinary session snapshot and render the same contribution for each message.
The host retains control of message sending and model selection.

Export the registration schema from the desktop executable.

```sh
hexu-ui --plugin-slot-schema > plugin-slot.schema.json
```

The schema validates the contribution ID. The existing compiled client API
defines the component tree. Hexu ignores unsupported slot versions and unknown
slots. Older clients can render these registrations as ordinary composer
contributions. Register a component that makes sense there as well.
