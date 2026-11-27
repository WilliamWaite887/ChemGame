# Item portraits

Transparent 192 × 144 PNGs shared by shop cards, stored-item rows and packaging
choices. The game loads these files directly; Blender is only an authoring tool.

Regenerate from the repository root with Blender 5.x:

```powershell
& 'C:\Program Files\Blender Foundation\Blender 5.2\blender.exe' --background --factory-startup --python tools/render_item_thumbnails.py
```

For one image, append `-- --only bottle` (or a comma-separated slug list).

Glassware, delivery tools, melee tools and bench modules are renders of the
game's checked-in GLBs. Other portraits are small procedural prop illustrations
in that script. Botanical colors and IDs come from `station.produce.ron`; their
illustrated silhouettes distinguish herbs, mushrooms, fruit and unusual
specimens. These are menu illustrations, rather than replacement world meshes.
