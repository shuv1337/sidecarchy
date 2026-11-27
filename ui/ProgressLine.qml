pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import qs.Commons as Commons

Item {
  id: root

  property bool active: false
  property bool opened: false
  property color foreground: Commons.Color.popups.text
  property color accent: Commons.Color.accent
  readonly property bool mirrored: LayoutMirroring.enabled
  readonly property bool animating: slideAnim.running

  visible: active
  implicitHeight: active ? Math.max(1, Style.spacing.hairline) : 0
  height: implicitHeight
  clip: true

  Rectangle {
    anchors.fill: parent
    color: Commons.Util.alpha(root.foreground, 0.14)
  }

  Rectangle {
    id: indicator
    height: parent.height
    width: Style.reduceMotion ? parent.width : Math.max(Style.space(48), Math.round(parent.width * 0.35))
    color: root.accent
    x: Style.reduceMotion ? 0 : (root.mirrored ? root.width : -width)

    NumberAnimation on x {
      id: slideAnim
      running: root.opened && root.visible && root.active && !Style.reduceMotion && root.width > 0
      from: root.mirrored ? root.width : -indicator.width
      to: root.mirrored ? -indicator.width : root.width
      duration: Style.duration(1100)
      loops: Animation.Infinite
      easing.type: Easing.Bezier
      easing.bezierCurve: Style.easeOut
      onRunningChanged: {
        if (!running) indicator.x = Style.reduceMotion ? 0 : (root.mirrored ? root.width : -indicator.width)
      }
    }
  }
}
