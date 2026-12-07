#include "sceneview.h"

#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLoggingCategory>
#include <QOpenGLContext>
#include <QProcess>
#include <QRegularExpression>
#include <QOpenGLFunctions>
#include <QQuickWindow>
#include <QSGRendererInterface>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QStandardPaths>
#include <QtQuick/qsgtexture_platform.h>

#include <EGL/egl.h>
#include <EGL/eglext.h>

#include <cerrno>
#include <cstring>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

Q_LOGGING_CATEGORY(lcView, "wescene.view", QtWarningMsg)

namespace {

// Keep in step with renderer/crates/werender/src/protocol.rs.
constexpr uint32_t kVersion = 4;
// Hello's flags.
constexpr uint32_t kHelloAudio = 1;
constexpr uint32_t kHello = 1;
constexpr uint32_t kBuffers = 2;
constexpr uint32_t kRelease = 3;
constexpr uint32_t kFrame = 4;
constexpr uint32_t kError = 5;
constexpr uint32_t kSounds = 6;
constexpr uint32_t kPointer = 7;
constexpr int kMaxBuffers = 16;
// DRM_FORMAT_MOD_INVALID: the driver's implicit layout.
constexpr uint64_t kModInvalid = 0x00ffffffffffffffULL;

void putU32(QByteArray &out, uint32_t v)
{
    for (int i = 0; i < 4; ++i)
        out.append(char((v >> (8 * i)) & 0xff));
}

struct Reader {
    const QByteArray &bytes;
    int at = 0;
    bool ok = true;
    uint64_t take(int n)
    {
        if (at + n > bytes.size()) {
            ok = false;
            return 0;
        }
        uint64_t v = 0;
        for (int i = 0; i < n; ++i)
            v |= uint64_t(uint8_t(bytes[at + i])) << (8 * i);
        at += n;
        return v;
    }
    uint32_t u32() { return uint32_t(take(4)); }
    uint64_t u64() { return take(8); }
    QString rest()
    {
        QString s = QString::fromUtf8(bytes.mid(at));
        at = bytes.size();
        return s;
    }
};

using CreateImage = EGLImageKHR (*)(EGLDisplay, EGLContext, EGLenum, EGLClientBuffer, const EGLint *);
using DestroyImage = EGLBoolean (*)(EGLDisplay, EGLImageKHR);
using TargetTexture = void (*)(GLenum, void *);

// The node owns the imported textures. It lives on the render thread and
// is deleted there, with the scene graph's context current.
class FrameNode : public QSGSimpleTextureNode
{
public:
    ~FrameNode() override { clear(); }

    // Imports every buffer of a set; false (with a reason) if any fails.
    bool import(QQuickWindow *window, const SceneView::BufferSet &set, QString *error)
    {
        clear();
        generation = set.generation;
        auto *gl = QOpenGLContext::currentContext();
        if (!gl) {
            *error = QStringLiteral("no OpenGL context in the scene graph");
            return false;
        }
        display = eglGetCurrentDisplay();
        auto create = reinterpret_cast<CreateImage>(eglGetProcAddress("eglCreateImageKHR"));
        destroy = reinterpret_cast<DestroyImage>(eglGetProcAddress("eglDestroyImageKHR"));
        auto target = reinterpret_cast<TargetTexture>(eglGetProcAddress("glEGLImageTargetTexture2DOES"));
        if (display == EGL_NO_DISPLAY || !create || !destroy || !target) {
            *error = QStringLiteral("the scene graph isn't on EGL with dmabuf import");
            return false;
        }
        auto *f = gl->functions();
        for (const auto &b : set.buffers) {
            std::vector<EGLint> attributes = {
                EGL_WIDTH, EGLint(set.width),
                EGL_HEIGHT, EGLint(set.height),
                EGL_LINUX_DRM_FOURCC_EXT, EGLint(set.fourcc),
                EGL_DMA_BUF_PLANE0_FD_EXT, b.fd,
                EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGLint(b.offset),
                EGL_DMA_BUF_PLANE0_PITCH_EXT, EGLint(b.stride),
            };
            if (set.modifier != kModInvalid) {
                attributes.insert(attributes.end(), {
                    EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGLint(set.modifier & 0xffffffff),
                    EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, EGLint(set.modifier >> 32),
                });
            }
            attributes.push_back(EGL_NONE);
            EGLImageKHR image = create(display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attributes.data());
            if (image == EGL_NO_IMAGE_KHR) {
                *error = QStringLiteral("can't import the renderer's buffer (EGL error 0x%1)").arg(eglGetError(), 0, 16);
                return false;
            }
            GLuint texture = 0;
            f->glGenTextures(1, &texture);
            f->glBindTexture(GL_TEXTURE_2D, texture);
            target(GL_TEXTURE_2D, image);
            f->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            f->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            f->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            f->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            // Opaque: a wallpaper has nothing behind it to blend with.
            QSGTexture *t = QNativeInterface::QSGOpenGLTexture::fromNative(texture, window, QSize(int(set.width), int(set.height)), {});
            imports.push_back({image, texture, t});
        }
        return true;
    }

    void clear()
    {
        // The node's texture pointer dangles until the next setTexture;
        // setTexture(nullptr) would crash, and nothing draws in between.
        auto *gl = QOpenGLContext::currentContext();
        for (auto &s : imports) {
            delete s.texture;
            // Without a context the GL texture leaks rather than crashing;
            // the scene graph normally deletes nodes with it current.
            if (gl)
                gl->functions()->glDeleteTextures(1, &s.id);
            if (destroy)
                destroy(display, s.image);
        }
        imports.clear();
        generation = -1;
    }

    struct Slot {
        EGLImageKHR image;
        GLuint id;
        QSGTexture *texture;
    };
    std::vector<Slot> imports;
    int generation = -1;
    EGLDisplay display = EGL_NO_DISPLAY;
    DestroyImage destroy = nullptr;
};

} // namespace

SceneView::BufferSet::~BufferSet()
{
    for (auto &b : buffers)
        if (b.fd >= 0)
            ::close(b.fd);
}

SceneView::SceneView(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    m_connectTimer.setSingleShot(true);
    connect(&m_connectTimer, &QTimer::timeout, this, &SceneView::connectToRenderer);
}

SceneView::~SceneView()
{
    disconnectFromRenderer();
}

void SceneView::setProject(const QString &project)
{
    if (project == m_project)
        return;
    m_project = project;
    Q_EMIT projectChanged();
    scheduleReconnect();
}

void SceneView::setFps(int fps)
{
    if (fps == m_fps)
        return;
    m_fps = fps;
    Q_EMIT fpsChanged();
    scheduleReconnect();
}

void SceneView::setAudioResponse(bool on)
{
    if (on == m_audioResponse)
        return;
    m_audioResponse = on;
    Q_EMIT audioResponseChanged();
    scheduleReconnect();
}

void SceneView::setProperties(const QString &properties)
{
    if (properties == m_properties)
        return;
    m_properties = properties;
    Q_EMIT propertiesChanged();
    scheduleReconnect();
}

void SceneView::setSocketPath(const QString &path)
{
    if (path == m_socketPath)
        return;
    m_socketPath = path;
    Q_EMIT socketPathChanged();
    scheduleReconnect();
}

void SceneView::setPaused(bool paused)
{
    if (paused == m_paused)
        return;
    m_paused = paused;
    qCDebug(lcView) << (paused ? "paused" : "resumed");
    Q_EMIT pausedChanged();
    if (!paused) {
        for (int b : m_held)
            sendRelease(b);
        m_held.clear();
    }
}

void SceneView::setRenderer(const QString &renderer)
{
    if (renderer == m_renderer)
        return;
    m_renderer = renderer;
    Q_EMIT rendererChanged();
    scheduleConnect();
}

// Starts the renderer if it's set and wasn't started in the last 15 s (it
// takes a moment to listen, and a broken one shouldn't be restarted in a loop).
// With [replace], it takes over the socket from one that's running.
bool SceneView::startRenderer(const QString &socketPath, bool replace)
{
    if (m_renderer.isEmpty() || (m_lastStart.isValid() && m_lastStart.elapsed() < 15000))
        return false;
    m_lastStart.start();
    QStringList arguments;
    if (!m_socketPath.isEmpty())
        arguments << QStringLiteral("--socket") << socketPath;
    if (replace)
        arguments << QStringLiteral("--replace");
    if (!QProcess::startDetached(m_renderer, arguments)) {
        setError(QStringLiteral("can't start the renderer %1").arg(m_renderer));
        return false;
    }
    qCDebug(lcView) << "started" << m_renderer << arguments;
    return true;
}

void SceneView::setError(const QString &error)
{
    if (error == m_error)
        return;
    m_error = error;
    if (!error.isEmpty())
        qWarning("SceneView: %s", qPrintable(error));
    Q_EMIT errorChanged();
}

void SceneView::componentComplete()
{
    QQuickItem::componentComplete();
    scheduleConnect();
}

void SceneView::geometryChange(const QRectF &now, const QRectF &before)
{
    QQuickItem::geometryChange(now, before);
    if (now.size() != before.size())
        scheduleConnect();
}

void SceneView::itemChange(ItemChange change, const ItemChangeData &value)
{
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange || change == ItemDevicePixelRatioHasChanged)
        scheduleConnect();
}

// Waits for the size and settings to settle: a resize sends many changes.
void SceneView::scheduleConnect()
{
    m_failed = false;
    if (isComponentComplete())
        m_connectTimer.start(150);
}

// For a change the renderer has to hear (another scene, fps, sound): a new
// connection, with a new hello. connectToRenderer() alone keeps a working
// connection whose size is unchanged.
void SceneView::scheduleReconnect()
{
    m_requested = QSize();
    scheduleConnect();
}

void SceneView::connectToRenderer()
{
    QQuickWindow *w = window();
    const qreal ratio = w ? w->effectiveDevicePixelRatio() : 1.0;
    const QSize size(qRound(width() * ratio), qRound(height() * ratio));
    if (m_socket >= 0 && size == m_requested)
        return;
    disconnectFromRenderer();
    if (m_project.isEmpty() || !w || size.isEmpty())
        return;

    QString path = m_socketPath;
    if (path.isEmpty())
        path = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation) + QStringLiteral("/wallpaper-fetcher/renderer.sock");
    // The running renderer is older than this plugin (the app was updated
    // while it ran): start ours in its place, then connect to that.
    if (m_replaceRenderer && startRenderer(path, true)) {
        m_replaceRenderer = false;
        m_connectTimer.start(500);
        return;
    }
    const QByteArray encoded = QFile::encodeName(path);
    sockaddr_un address{};
    address.sun_family = AF_UNIX;
    if (size_t(encoded.size()) >= sizeof(address.sun_path)) {
        setError(QStringLiteral("the socket path is too long: %1").arg(path));
        return;
    }
    std::memcpy(address.sun_path, encoded.constData(), encoded.size());
    m_socket = ::socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (m_socket < 0 || ::connect(m_socket, reinterpret_cast<sockaddr *>(&address), sizeof address) != 0) {
        setError(QStringLiteral("the renderer isn't running (%1)").arg(QString::fromLocal8Bit(std::strerror(errno))));
        disconnectFromRenderer();
        startRenderer(path);
        // Keep trying: the renderer may be starting.
        m_connectTimer.start(m_renderer.isEmpty() ? 2000 : 500);
        return;
    }
    m_requested = size;
    qCDebug(lcView) << "connected to" << path << "asking for" << size;
    m_notifier = std::make_unique<QSocketNotifier>(m_socket, QSocketNotifier::Read);
    connect(m_notifier.get(), &QSocketNotifier::activated, this, &SceneView::readMessages);

    QByteArray hello;
    const uint32_t flags = m_audioResponse ? kHelloAudio : 0;
    const QByteArray project = QFile::encodeName(m_project);
    for (uint32_t v : {kHello, kVersion, uint32_t(size.width()), uint32_t(size.height()), uint32_t(qBound(1, m_fps, 240)), flags,
                       uint32_t(project.size())})
        putU32(hello, v);
    hello.append(project);
    hello.append(m_properties.toUtf8());
    if (::send(m_socket, hello.constData(), hello.size(), MSG_NOSIGNAL) < 0) {
        setError(QStringLiteral("can't talk to the renderer"));
        disconnectFromRenderer();
        m_connectTimer.start(2000);
        return;
    }
    if (!m_swapConnection)
        m_swapConnection = connect(w, &QQuickWindow::frameSwapped, this, &SceneView::releaseSwapped, Qt::QueuedConnection);
    // A new renderer (or scene) hasn't heard where the pointer is.
    sendPointer();
}

void SceneView::disconnectFromRenderer()
{
    m_notifier.reset();
    if (m_socket >= 0)
        ::close(m_socket);
    m_socket = -1;
    m_requested = QSize();
    m_pending = -1;
    m_afterSwap.clear();
    m_held.clear();
    // A new connection may give them to another screen.
    if (!m_sounds.isEmpty()) {
        m_sounds.clear();
        Q_EMIT soundsChanged();
    }
    // The node keeps showing the last frame until new buffers arrive; the
    // old fds stay open with it so its textures stay valid.
}

void SceneView::readMessages()
{
    while (m_socket >= 0) {
        QByteArray bytes(65536, Qt::Uninitialized);
        union {
            char buf[CMSG_SPACE(sizeof(int) * kMaxBuffers)];
            cmsghdr align;
        } control;
        iovec iov{bytes.data(), size_t(bytes.size())};
        msghdr msg{};
        msg.msg_iov = &iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.buf;
        msg.msg_controllen = sizeof control.buf;
        const ssize_t n = ::recvmsg(m_socket, &msg, MSG_DONTWAIT | MSG_CMSG_CLOEXEC);
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR))
            return;
        std::vector<int> fds;
        for (cmsghdr *c = CMSG_FIRSTHDR(&msg); c; c = CMSG_NXTHDR(&msg, c)) {
            if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS) {
                const size_t count = (c->cmsg_len - CMSG_LEN(0)) / sizeof(int);
                const int *p = reinterpret_cast<const int *>(CMSG_DATA(c));
                fds.insert(fds.end(), p, p + count);
            }
        }
        if (n <= 0) {
            for (int fd : fds)
                ::close(fd);
            if (m_error.isEmpty())
                setError(QStringLiteral("the renderer stopped"));
            disconnectFromRenderer();
            m_connectTimer.start(2000);
            return;
        }
        bytes.truncate(int(n));
        qCDebug(lcView) << "message" << n << "bytes," << fds.size() << "fds";
        handleMessage(bytes, fds);
        for (int fd : fds)
            ::close(fd);
    }
}

// Takes the fds it keeps out of `fds`; the caller closes the rest.
void SceneView::handleMessage(const QByteArray &bytes, std::vector<int> &fds)
{
    Reader r{bytes};
    switch (r.u32()) {
    case kBuffers: {
        const uint32_t count = r.u32();
        auto set = std::make_shared<BufferSet>();
        set->width = r.u32();
        set->height = r.u32();
        set->fourcc = r.u32();
        set->modifier = r.u64();
        for (uint32_t i = 0; i < count && r.ok; ++i) {
            Buffer b;
            b.stride = r.u32();
            b.offset = r.u32();
            set->buffers.push_back(b);
        }
        if (!r.ok || count > kMaxBuffers || fds.size() != count) {
            setError(QStringLiteral("the renderer sent a bad buffer list"));
            return;
        }
        for (uint32_t i = 0; i < count; ++i)
            set->buffers[i].fd = fds[i];
        fds.clear();
        set->generation = ++m_generation;
        setError(QString());
        m_buffers = set;
        m_pending = -1;
        m_shown = -1;
        m_afterSwap.clear();
        m_held.clear();
        break;
    }
    case kFrame: {
        const int buffer = int(r.u32());
        if (!r.ok || !m_buffers || buffer >= int(m_buffers->buffers.size()))
            return;
        if (m_failed) {
            disconnectFromRenderer();
            return;
        }
        // A newer frame came before the last was shown: skip that one.
        if (m_pending >= 0)
            sendRelease(m_pending);
        m_pending = buffer;
        update();
        break;
    }
    case kError: {
        const QString message = r.rest();
        setError(QStringLiteral("renderer: %1").arg(message));
        // As every renderer words it: "the plugin speaks version N, the renderer M".
        static const QRegularExpression versions(QStringLiteral("speaks version (\\d+), the renderer (\\d+)"));
        const QRegularExpressionMatch m = versions.match(message);
        if (m.hasMatch() && m.captured(2).toUInt() < kVersion)
            m_replaceRenderer = true;
        break;
    }
    case kSounds: {
        const QJsonDocument json = QJsonDocument::fromJson(r.rest().toUtf8());
        const QVariantList sounds = json.object().value(QStringLiteral("sounds")).toArray().toVariantList();
        qCDebug(lcView) << "sounds" << sounds;
        if (sounds != m_sounds) {
            m_sounds = sounds;
            Q_EMIT soundsChanged();
        }
        break;
    }
    default:
        break;
    }
}

void SceneView::setPointer(qreal x, qreal y, bool down)
{
    if (width() <= 0 || height() <= 0)
        return;
    const float px = float(qBound(0.0, x / width(), 1.0));
    const float py = float(qBound(0.0, y / height(), 1.0));
    if (m_pointerKnown && px == m_pointerX && py == m_pointerY && down == m_pointerDown)
        return;
    m_pointerKnown = true;
    m_pointerX = px;
    m_pointerY = py;
    m_pointerDown = down;
    sendPointer();
}

void SceneView::sendPointer()
{
    if (m_socket < 0 || !m_pointerKnown)
        return;
    QByteArray message;
    putU32(message, kPointer);
    uint32_t bits;
    std::memcpy(&bits, &m_pointerX, 4);
    putU32(message, bits);
    std::memcpy(&bits, &m_pointerY, 4);
    putU32(message, bits);
    putU32(message, m_pointerDown ? 1 : 0);
    // Dropped rather than waited for when the socket is full: the next
    // move sends a newer position anyway.
    ::send(m_socket, message.constData(), message.size(), MSG_NOSIGNAL | MSG_DONTWAIT);
}

void SceneView::sendRelease(int buffer)
{
    if (m_socket < 0)
        return;
    if (m_paused) {
        m_held.push_back(buffer);
        return;
    }
    QByteArray message;
    putU32(message, kRelease);
    putU32(message, uint32_t(buffer));
    ::send(m_socket, message.constData(), message.size(), MSG_NOSIGNAL | MSG_DONTWAIT);
}

// On the GUI thread, after a frame has gone to the screen.
void SceneView::releaseSwapped()
{
    for (int b : m_afterSwap)
        sendRelease(b);
    m_afterSwap.clear();
}

// On the render thread, with the GUI thread blocked.
QSGNode *SceneView::updatePaintNode(QSGNode *old, UpdatePaintNodeData *)
{
    auto *node = static_cast<FrameNode *>(old);
    qCDebug(lcView) << "sync: buffers" << (m_buffers ? m_buffers->generation : 0) << "pending" << m_pending << "shown" << m_shown;
    if (!m_buffers) {
        delete node;
        return nullptr;
    }
    if (window()->rendererInterface()->graphicsApi() != QSGRendererInterface::OpenGL) {
        setError(QStringLiteral("Qt Quick isn't drawing with OpenGL here, which showing the renderer's frames needs"));
        m_failed = true;
        delete node;
        return nullptr;
    }
    if (!node)
        node = new FrameNode;
    if (node->generation != m_buffers->generation) {
        QString error;
        if (!node->import(window(), *m_buffers, &error)) {
            setError(error);
            m_failed = true;
            delete node;
            m_buffers.reset();
            return nullptr;
        }
    }
    qCDebug(lcView) << "imported" << node->imports.size();
    if (m_pending >= 0) {
        if (m_shown >= 0)
            m_afterSwap.push_back(m_shown);
        m_shown = m_pending;
        m_pending = -1;
        node->setTexture(node->imports[size_t(m_shown)].texture);
        ++m_framesShown;
        QMetaObject::invokeMethod(this, &SceneView::framesShownChanged, Qt::QueuedConnection);
    }
    if (m_shown < 0) {
        delete node;
        return nullptr;
    }
    node->setRect(boundingRect());
    // The renderer draws with OpenGL's bottom-up rows.
    node->setTextureCoordinatesTransform(QSGSimpleTextureNode::MirrorVertically);
    node->setFiltering(QSGTexture::Linear);
    return node;
}
