# Focus mode

Focus mode edits the objects inside a group or a clip frame without
ungrouping it, with the rest of the drawing faded behind it.

## Entering and leaving

- Double-click a group or a clip frame with the Pick tool (Tools > Options >
  Workspace > Edit: "Double-click to activate focus mode", on by
  default). The object under the pointer inside it comes selected
  (#2157).
  A dimension is one object and does not come into focus. The middle of a group works as any other place
  of it (`pick_drag_tests::a_double_click_on_the_middle_of_a_group_goes_into_it`).
- Right-click an object > Bring into Focus. For a plain object inside a
  group, the group that holds it gets the focus and the object stays
  selected.
- Focus can go deeper: double-click a group inside the focused group.
- Esc with nothing selected goes up one step; once at the top it leaves
  focus mode. The ✕ on the breadcrumb leaves at once, and so does a
  double click on an empty place outside the focused object (#4322,
  `pick_drag_tests::combine_live_inside_a_group_leaves_picking_working`).

## Breadcrumb

A bar at the top left of the drawing window shows the document title,
then each group on the way down to the focused one. A click on the
title leaves focus mode; a click on a step goes back to that group.

## While focused

- Clicks and marquees pick the members of the focused object, not the
  object itself, so every Pick tool action (move, scale, colour, delete)
  works on its members. A focused clip frame's members are its contents,
  where the frame shows them; a double click on a text among them edits
  it in place, inside the frame (#2157,
  `pick_drag_tests::a_focused_clip_frame_picks_and_edits_its_contents`).
- Everything else is drawn at the "Visibility of inactive objects"
  (Tools > Options > TraceDraw > Edit, 0 to 100 %, default 20 %; Reset restores
  it). The focused object is drawn again at full strength on top. The
  same setting fades the page while a clip frame's contents are edited.
  At 0 % the rest of the page is not drawn at all, so a crowded page
  costs nothing while it is hidden (#981).
- Exports and printing are not affected.

## Formula

Every pixel of the page is multiplied by `visibility / 100`, then the
focused object is rendered over it with its parents' transformation.
At 0 the page and its layers are skipped and only the focused object
is rendered.
