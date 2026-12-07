// SceneView: shows a scene drawn by wallpaper-fetcher-renderer.
//
//   import "WeScene"
//   SceneView { anchors.fill: parent; project: "/path/to/workshop/item" }
//
// The item connects to the renderer's socket, asks for the scene at its own
// size in device pixels, and shows the dmabufs the renderer draws into. The
// protocol is described in renderer/crates/werender/src/protocol.rs.
#pragma once

#include <QByteArray>
#include <QElapsedTimer>
#include <QQuickItem>
#include <QSocketNotifier>
#include <QString>
#include <QTimer>
#include <QVariantList>
#include <cstdint>
#include <memory>
#include <vector>

class SceneView : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT
    // The Wallpaper Engine project folder (the one with project.json).
    Q_PROPERTY(QString project READ project WRITE setProject NOTIFY projectChanged)
    Q_PROPERTY(int fps READ fps WRITE setFps NOTIFY fpsChanged)
    // Scenes that respond to sound may listen to what the system plays (the
    // renderer records it while they're drawn). Off: they get silence.
    Q_PROPERTY(bool audioResponse READ audioResponse WRITE setAudioResponse NOTIFY audioResponseChanged)
    // The user's values for the scene's properties, a JSON object over
    // project.json's (empty for none).
    Q_PROPERTY(QString properties READ properties WRITE setProperties NOTIFY propertiesChanged)
    // Empty for the default, $XDG_RUNTIME_DIR/wallpaper-fetcher/renderer.sock.
    Q_PROPERTY(QString socketPath READ socketPath WRITE setSocketPath NOTIFY socketPathChanged)
    // Stops the renderer drawing (while the desktop is covered, say): it
    // only draws into buffers handed back, and none are while paused. The
    // last frame stays up.
    Q_PROPERTY(bool paused READ paused WRITE setPaused NOTIFY pausedChanged)
    // The renderer to start when none is running; empty to only connect.
    Q_PROPERTY(QString renderer READ renderer WRITE setRenderer NOTIFY rendererChanged)
    // Why nothing is shown, or empty.
    Q_PROPERTY(QString error READ error NOTIFY errorChanged)
    // Frames shown so far; for tests and for fading in on the first one.
    Q_PROPERTY(int framesShown READ framesShown NOTIFY framesShownChanged)
    // The scene's sounds for this screen to play, as the renderer sends
    // them: [{files: [path, ...], volume: 0-1, mode: "loop"|"random"|"single"}].
    // Empty when the scene has none, or another screen plays them.
    Q_PROPERTY(QVariantList sounds READ sounds NOTIFY soundsChanged)

public:
    explicit SceneView(QQuickItem *parent = nullptr);
    ~SceneView() override;

    QString project() const { return m_project; }
    void setProject(const QString &project);
    int fps() const { return m_fps; }
    void setFps(int fps);
    bool audioResponse() const { return m_audioResponse; }
    void setAudioResponse(bool on);
    QString properties() const { return m_properties; }
    void setProperties(const QString &properties);
    QString socketPath() const { return m_socketPath; }
    void setSocketPath(const QString &path);
    bool paused() const { return m_paused; }
    void setPaused(bool paused);
    QString renderer() const { return m_renderer; }
    void setRenderer(const QString &renderer);
    QString error() const { return m_error; }
    int framesShown() const { return m_framesShown; }
    QVariantList sounds() const { return m_sounds; }

    // Where the pointer is over this item, in its own coordinates, and
    // whether the left button is down; passed on to the renderer for
    // parallax and the scene's pointer effects.
    Q_INVOKABLE void setPointer(qreal x, qreal y, bool down);

    // What the render thread needs to import a set of buffers. The fds stay
    // open (owned here) until the set is replaced.
    struct Buffer {
        int fd = -1;
        uint32_t stride = 0;
        uint32_t offset = 0;
    };
    struct BufferSet {
        int generation = 0;
        uint32_t width = 0, height = 0, fourcc = 0;
        uint64_t modifier = 0;
        std::vector<Buffer> buffers;
        ~BufferSet();
    };

Q_SIGNALS:
    void projectChanged();
    void fpsChanged();
    void audioResponseChanged();
    void propertiesChanged();
    void socketPathChanged();
    void rendererChanged();
    void pausedChanged();
    void errorChanged();
    void framesShownChanged();
    void soundsChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *old, UpdatePaintNodeData *) override;
    void geometryChange(const QRectF &now, const QRectF &before) override;
    void componentComplete() override;
    void itemChange(ItemChange change, const ItemChangeData &value) override;

private:
    void scheduleConnect();
    void scheduleReconnect();
    void connectToRenderer();
    void disconnectFromRenderer();
    void readMessages();
    void handleMessage(const QByteArray &bytes, std::vector<int> &fds);
    void sendRelease(int buffer);
    void sendPointer();
    void releaseSwapped();
    void setError(const QString &error);
    bool startRenderer(const QString &socketPath, bool replace = false);

    QString m_project;
    int m_fps = 30;
    bool m_audioResponse = false;
    QString m_properties;
    QString m_socketPath;
    QString m_renderer;
    bool m_paused = false;
    // Buffers kept back while paused.
    std::vector<int> m_held;
    QElapsedTimer m_lastStart;
    QString m_error;
    int m_framesShown = 0;
    QVariantList m_sounds;
    // The pointer, 0-1 across the item from the top left, once known.
    bool m_pointerKnown = false;
    float m_pointerX = 0.5f, m_pointerY = 0.5f;
    bool m_pointerDown = false;

    // The scene graph can't show the frames (not OpenGL, or the import
    // failed): stop asking for them until a setting changes.
    bool m_failed = false;
    // The renderer said it speaks an older protocol: start ours in its place.
    bool m_replaceRenderer = false;
    int m_socket = -1;
    std::unique_ptr<QSocketNotifier> m_notifier;
    QTimer m_connectTimer;
    QSize m_requested;

    std::shared_ptr<BufferSet> m_buffers;
    int m_generation = 0;
    // The newest frame the renderer has sent and the scene graph hasn't taken.
    int m_pending = -1;
    // The frame the scene graph shows.
    int m_shown = -1;
    // Frames the scene graph stopped showing; handed back once the frame
    // that replaced them has been swapped to the screen.
    std::vector<int> m_afterSwap;
    QMetaObject::Connection m_swapConnection;
};
