AETHERFLOW ICON SET
===================

macOS/
  Aetherflow-color.icns                Drop-in app icon (16-1024, simplified art at 16/32)
  MenuBar/AetherflowTemplate@2x.png    Menu bar icon. Keep "Template" in the name (or set
                                       isTemplate = true) and macOS tints it for light/dark.

Windows/
  Aetherflow-color.ico / -mono.ico     App/exe icon: 16-40 flat art, 48-256 3D render
  Tray-white.ico                       Notification-area icon for dark taskbars (Win 11 default)
  Tray-black.ico                       Notification-area icon for light taskbars
  Aetherflow-*-512.png                 Store / installer art

Linux/
  hicolor/                             Copy into ~/.local/share/icons/hicolor/ (or /usr/share/icons/hicolor/)
                                       then run: gtk-update-icon-cache ~/.local/share/icons/hicolor
  hicolor/symbolic/apps/aetherflow-symbolic.svg   Tray/panel icon (GNOME/KDE recolor it)
  aetherflow.desktop                   Launcher entry (Icon=aetherflow)

The 2048px renders, SVG glyphs, iconsets and 1024px masters these were made from
are kept out of the repo. Only what a build or installer uses is here.
