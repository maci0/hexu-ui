package ai.hexu.mobile

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Typeface
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.graphics.drawable.StateListDrawable
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.widget.*
import android.window.OnBackInvokedDispatcher
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.widget.doAfterTextChanged
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import com.journeyapps.barcodescanner.ScanIntentResult
import com.journeyapps.barcodescanner.ScanOptions
import org.json.JSONObject

class MainActivity : Activity() {
    companion object {
        private const val SCAN_REQUEST = 2
        private const val PHOTO_REQUEST = 3
        init { System.loadLibrary("hexu_ui_mobile") }
    }
    private external fun exchange(action: String, arg: String = "", extra: String = ""): String?

    private enum class Screen { LOGIN, CONNECTING, DIRECTORY, CONVERSATION }

    private val navy by lazy { getColor(R.color.hexu_navy) }
    private val surfaceColor by lazy { getColor(R.color.hexu_surface) }
    private val surfaceElevated by lazy { getColor(R.color.hexu_surface_elevated) }
    private val surfaceUser by lazy { getColor(R.color.hexu_surface_user) }
    private val surfaceTool by lazy { getColor(R.color.hexu_surface_tool) }
    private val borderSubtle by lazy { getColor(R.color.hexu_border_subtle) }
    private val borderDivider by lazy { getColor(R.color.hexu_border_divider) }
    private val borderIdle by lazy { getColor(R.color.hexu_border_idle) }
    private val borderUser by lazy { getColor(R.color.hexu_border_user) }
    private val borderError by lazy { getColor(R.color.hexu_border_error) }
    private val borderWarning by lazy { getColor(R.color.hexu_border_warning) }
    private val peach by lazy { getColor(R.color.hexu_peach) }
    private val textPrimary by lazy { getColor(R.color.hexu_text) }
    private val caption by lazy { getColor(R.color.hexu_caption) }
    private val rippleColor by lazy { getColor(R.color.hexu_ripple) }
    private val errorColor by lazy { getColor(R.color.hexu_error) }
    private val errorBg by lazy { getColor(R.color.hexu_error_bg) }
    private val warningBg by lazy { getColor(R.color.hexu_warning_bg) }
    private val statusRunning by lazy { getColor(R.color.hexu_status_running) }
    private val statusWarning by lazy { getColor(R.color.hexu_status_warning) }
    private val statusDanger by lazy { getColor(R.color.hexu_status_danger) }
    private val statusRateLimit by lazy { getColor(R.color.hexu_status_rate_limit) }
    private val statusSuccess by lazy { getColor(R.color.hexu_status_success) }
    private val statusIdle by lazy { getColor(R.color.hexu_status_idle) }

    private val root by lazy {
        column().apply {
            isFocusable = true
            isFocusableInTouchMode = true
        }
    }
    private val prefs by lazy { getPreferences(MODE_PRIVATE) }
    private var screen = Screen.LOGIN
    private var snapshot = JSONObject()
    private var selected = ""
    private val drafts = mutableMapOf<String, String>()
    private var sending = ""
    private var query = ""
    private var afterPermission: (() -> Unit)? = null
    private var endpointInput: EditText? = null
    private var photoButton: View? = null
    private var loginFailure: TextView? = null
    private var searchView: SearchView? = null
    private lateinit var addressError: TextView
    private var lastEndpoint: String? = null
    private lateinit var list: ListView
    private lateinit var composer: EditText
    private lateinit var send: Button
    private lateinit var notice: TextView
    private var conversationTitle: TextView? = null
    private var conversationSubtitle: TextView? = null
    private var conversationStatusDot: View? = null
    private var previousLines = ""

    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()
    private fun column() = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    private fun row() = LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL }
    private fun LinearLayout.fill(view: View) {
        val vertical = orientation == LinearLayout.VERTICAL
        addView(view, LinearLayout.LayoutParams(if (vertical) -1 else 0, if (vertical) 0 else -2, 1f))
    }
    private fun label(value: String, size: Float = 16f, color: Int = textPrimary) =
        TextView(this).apply {
            text = value
            textSize = size
            setTextColor(color)
            setPadding(0, dp(4), 0, dp(4))
        }
    private fun button(title: String, click: () -> Unit) = Button(this).apply {
        text = title
        isAllCaps = false
        setTextColor(peach)
        setOnClickListener { click() }
    }

    private inner class MaxWidthColumn(private val maxWidthPx: Int) : LinearLayout(this@MainActivity) {
        init { orientation = VERTICAL }
        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            val mode = MeasureSpec.getMode(widthMeasureSpec)
            val size = MeasureSpec.getSize(widthMeasureSpec)
            val constrained = when {
                mode == MeasureSpec.UNSPECIFIED -> MeasureSpec.makeMeasureSpec(maxWidthPx, MeasureSpec.AT_MOST)
                size > maxWidthPx -> MeasureSpec.makeMeasureSpec(maxWidthPx, mode)
                else -> widthMeasureSpec
            }
            super.onMeasure(constrained, heightMeasureSpec)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }
        root.setBackgroundColor(navy)
        ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
            val fullBleed = screen == Screen.LOGIN
            val side = if (fullBleed) 0 else dp(16)
            val top = if (fullBleed) 0 else dp(10)
            val bottom = if (fullBleed) 0 else dp(10)
            val edges = insets.getInsets(
                WindowInsetsCompat.Type.systemBars()
                    or WindowInsetsCompat.Type.ime()
                    or WindowInsetsCompat.Type.displayCutout()
            )
            view.setPadding(
                edges.left + side,
                edges.top + top,
                edges.right + side,
                edges.bottom + bottom,
            )
            WindowInsetsCompat.CONSUMED
        }
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) { back() }
        }
        setContentView(root)
        login()
    }

    @Deprecated("For Android 12 and earlier")
    override fun onBackPressed() = back()

    private fun back() {
        when (screen) {
            Screen.CONVERSATION -> {
                drafts[selected] = composer.text.toString()
                exchange("open")
                directory()
            }
            Screen.CONNECTING -> {
                exchange("disconnect")
                login()
            }
            Screen.LOGIN, Screen.DIRECTORY -> finish()
        }
    }

    private val poll = object : Runnable {
        override fun run() {
            exchange("poll")?.let { update(JSONObject(it)) }
            root.postDelayed(this, 150)
        }
    }

    override fun onStart() { super.onStart(); root.post(poll) }
    override fun onStop() { root.removeCallbacks(poll); super.onStop() }
    override fun onDestroy() { exchange("disconnect"); super.onDestroy() }

    private fun surface(color: Int, border: Int? = null, radiusDp: Int = 14) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(radiusDp).toFloat()
        if (border != null) setStroke(dp(1), border)
    }

    private fun rippleSurface(color: Int, border: Int? = null, radiusDp: Int = 14) =
        RippleDrawable(ColorStateList.valueOf(rippleColor), surface(color, border, radiusDp), null)

    private fun pillButton(title: String, primary: Boolean = false, minHeightDp: Int = 48, click: () -> Unit) =
        button(title, click).apply {
            textSize = 15f
            setTextColor(if (primary) navy else textPrimary)
            setTypeface(typeface, if (primary) Typeface.BOLD else Typeface.NORMAL)
            minWidth = dp(48)
            minimumWidth = dp(48)
            minHeight = dp(minHeightDp)
            minimumHeight = dp(minHeightDp)
            setPadding(dp(16), dp(10), dp(16), dp(10))
            background = rippleSurface(
                if (primary) peach else surfaceElevated,
                if (primary) null else borderSubtle,
                radiusDp = 12,
            )
        }

    private fun dividerView() = View(this).apply {
        setBackgroundColor(borderSubtle)
        layoutParams = LinearLayout.LayoutParams(-1, dp(1))
    }

    private fun statusDot(color: Int, sizeDp: Int = 7) = View(this).apply {
        background = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(color)
        }
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        layoutParams = LinearLayout.LayoutParams(dp(sizeDp), dp(sizeDp))
    }

    private fun EditText.styleBareInput(icon: Int) {
        setTextColor(textPrimary)
        setHintTextColor(caption)
        setSingleLine()
        setCompoundDrawablesRelativeWithIntrinsicBounds(icon, 0, 0, 0)
        compoundDrawablePadding = dp(12)
        minHeight = dp(52)
        textSize = 16f
        background = null
        setPadding(0, dp(10), 0, dp(10))
    }

    private fun inputContainer(input: EditText, trailing: View? = null): LinearLayout {
        val box = row().apply {
            background = surface(surfaceColor, borderIdle)
            setPadding(dp(16), 0, dp(4), 0)
            fill(input)
            if (trailing != null) addView(trailing)
        }
        input.setOnFocusChangeListener { _, hasFocus ->
            box.background = surface(surfaceColor, if (hasFocus) peach else borderIdle)
        }
        return box
    }

    private data class LineStyle(
        val bg: Int,
        val border: Int,
        val roleColor: Int,
        val textColor: Int,
        val bodySize: Float,
        val monospace: Boolean = false,
    )

    private fun errorBanner(initial: String = "") = label(initial, 14f, errorColor).apply {
        background = surface(errorBg, borderError, radiusDp = 12)
        setPadding(dp(14), dp(10), dp(14), dp(10))
        setLineSpacing(dp(2).toFloat(), 1.1f)
        layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) }
        visibility = if (initial.isEmpty()) View.GONE else View.VISIBLE
        accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
    }

    private fun pairAction(title: String, icon: Int, primary: Boolean = false, click: () -> Unit) =
        button(title, click).apply {
            textSize = 16f
            setTextColor(if (primary) navy else textPrimary)
            setTypeface(typeface, Typeface.BOLD)
            setCompoundDrawablesRelativeWithIntrinsicBounds(icon, 0, 0, 0)
            compoundDrawablePadding = if (icon != 0 && title.isNotEmpty()) dp(8) else 0
            minWidth = dp(48)
            minimumWidth = dp(48)
            minHeight = dp(54)
            minimumHeight = dp(54)
            setPadding(dp(16), dp(10), dp(16), dp(10))
            background = rippleSurface(
                if (primary) peach else surfaceElevated,
                if (primary) null else borderSubtle,
                radiusDp = 15,
            )
        }

    private fun LinearLayout.space(height: Int) = addView(Space(this@MainActivity), -1, dp(height))

    private fun formatStatus(status: String): Pair<String, Int> = when (status.lowercase()) {
        "needs_input", "needsinput", "waiting_for_input", "permission" -> "Needs input" to statusWarning
        "running", "working", "thinking", "streaming", "initializing" -> "Working" to statusRunning
        "failed", "error" -> "Failed" to statusDanger
        "rate_limited", "ratelimited" -> "Rate limited" to statusRateLimit
        "unread" -> "Unread" to statusSuccess
        "closed" -> "Closed" to statusIdle
        "idle", "ready", "" -> "Ready" to statusIdle
        else -> status.replace('_', ' ').replaceFirstChar { it.uppercase() } to caption
    }

    private fun clearTransientRefs() {
        endpointInput = null
        photoButton = null
        loginFailure = null
        searchView = null
        conversationTitle = null
        conversationSubtitle = null
        conversationStatusDot = null
    }

    private fun login(error: String = "") {
        screen = Screen.LOGIN
        clearTransientRefs()
        root.removeAllViews()
        selected = ""
        sending = ""
        snapshot = JSONObject()
        val url = EditText(this).apply {
            hint = "wss://host/ws"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or EditorInfo.IME_ACTION_NEXT
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
            setText(lastEndpoint ?: prefs.getString("endpoint", ""))
            id = View.generateViewId()
            styleBareInput(R.drawable.address)
        }
        val clearUrl = button("×") {
            url.text.clear()
            url.requestFocus()
        }.apply {
            textSize = 20f
            setTextColor(caption)
            contentDescription = "Clear address"
            minWidth = dp(48)
            minimumWidth = dp(48)
            minHeight = dp(48)
            minimumHeight = dp(48)
            layoutParams = LinearLayout.LayoutParams(dp(48), dp(48))
            setPadding(0, 0, 0, 0)
            background = rippleSurface(Color.TRANSPARENT, radiusDp = 24)
            visibility = if (url.text.isEmpty()) View.GONE else View.VISIBLE
        }
        endpointInput = url
        addressError = errorBanner()
        ViewCompat.requestApplyInsets(root)
        val password = EditText(this).apply {
            hint = "Enter password"
            id = View.generateViewId()
            styleBareInput(R.drawable.password)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            imeOptions = EditorInfo.IME_ACTION_GO
            typeface = Typeface.DEFAULT
        }
        var passwordVisible = false
        val togglePassword = button("Show") {}.apply {
            textSize = 13f
            setTextColor(caption)
            contentDescription = "Show password"
            minWidth = dp(48)
            minimumWidth = dp(48)
            minHeight = dp(48)
            minimumHeight = dp(48)
            setPadding(dp(12), 0, dp(12), 0)
            background = rippleSurface(Color.TRANSPARENT, radiusDp = 12)
            setOnClickListener {
                passwordVisible = !passwordVisible
                password.inputType = InputType.TYPE_CLASS_TEXT or if (passwordVisible) {
                    InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                } else {
                    InputType.TYPE_TEXT_VARIATION_PASSWORD
                }
                password.typeface = Typeface.DEFAULT
                password.setSelection(password.text.length)
                text = if (passwordVisible) "Hide" else "Show"
                contentDescription = if (passwordVisible) "Hide password" else "Show password"
            }
        }
        val warning = label("Unencrypted connection. Use wss:// outside a trusted network.", 13f, statusWarning).apply {
            background = surface(warningBg, borderWarning, radiusDp = 12)
            setPadding(dp(12), dp(8), dp(12), dp(8))
            setLineSpacing(dp(2).toFloat(), 1.1f)
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) }
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        val failure = errorBanner(error)
        loginFailure = failure
        val submit = pairAction("Connect", 0, primary = true) {
            val endpoint = url.text.toString().trim()
            val details = exchange("connection_info", endpoint)
            if (details == null) {
                showAddressError("Enter a WebSocket URL or a valid pairing link")
                return@pairAction
            }
            val info = JSONObject(details)
            val host = info.optString("host", "")
            val viaRelay = info.optBoolean("relay", false)
            val connect = {
                if (endpoint != lastEndpoint) drafts.clear()
                lastEndpoint = endpoint
                if (info.getBoolean("remember")) prefs.edit().putString("endpoint", endpoint).apply()
                exchange("connect", endpoint, password.text.toString())
                loginPending(host, viaRelay)
            }
            if (Build.VERSION.SDK_INT >= 37 && isLocal(host) &&
                checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) != PackageManager.PERMISSION_GRANTED) {
                afterPermission = connect
                requestPermissions(arrayOf(Manifest.permission.ACCESS_LOCAL_NETWORK), 1)
            } else connect()
        }
        fun validate() {
            val input = url.text.toString().trim()
            clearUrl.visibility = if (url.text.isEmpty()) View.GONE else View.VISIBLE
            warning.visibility = if (input.startsWith("ws://", true)) View.VISIBLE else View.GONE
            submit.isEnabled = input.isNotEmpty()
            submit.alpha = if (submit.isEnabled) 1f else 0.45f
        }
        validate()
        url.doAfterTextChanged {
            addressError.visibility = View.GONE
            failure.visibility = View.GONE
            validate()
        }
        password.doAfterTextChanged { failure.visibility = View.GONE }
        password.setOnEditorActionListener { _, action, _ ->
            action == EditorInfo.IME_ACTION_GO && submit.isEnabled && submit.performClick()
        }

        val camera = packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
        val pickPhoto = {
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                type = "image/*"
                addCategory(Intent.CATEGORY_OPENABLE)
            }, PHOTO_REQUEST)
        }
        val photo: View = if (camera) {
            ImageButton(this).apply {
                setImageResource(R.drawable.photo)
                scaleType = ImageView.ScaleType.CENTER
                contentDescription = "Choose QR image"
                background = rippleSurface(surfaceElevated, borderSubtle, radiusDp = 15)
                setOnClickListener { pickPhoto() }
            }
        } else {
            pairAction("Choose QR image", R.drawable.photo) { pickPhoto() }.apply {
                contentDescription = "Choose QR image"
            }
        }
        photoButton = photo

        val form = column().apply {
            setPadding(dp(24), dp(12), dp(24), dp(24))
            addView(label("Connect to a daemon", 32f).apply {
                setTypeface(typeface, Typeface.BOLD)
                letterSpacing = -0.025f
                isAccessibilityHeading = true
            })
            space(14)
            addView(row().apply {
                if (camera) {
                    fill(pairAction("Scan QR code", R.drawable.qr) { scan() })
                    addView(Space(this@MainActivity), dp(12), 1)
                    addView(photo, dp(54), dp(54))
                } else {
                    fill(photo)
                }
            })
            space(14)
            addView(row().apply {
                fun rule() = addView(
                    View(this@MainActivity).apply {
                        setBackgroundColor(borderDivider)
                        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                    },
                    LinearLayout.LayoutParams(0, dp(1), 1f),
                )
                rule()
                addView(label("or enter manually", 14f, caption).apply {
                    setPadding(dp(14), dp(6), dp(14), dp(6))
                })
                rule()
            })
            space(12)
            addView(label("Daemon URL or pairing link", 14f, caption).apply {
                setTypeface(typeface, Typeface.BOLD)
                labelFor = url.id
            })
            space(4)
            addView(inputContainer(url, clearUrl))
            addView(addressError)
            space(14)
            addView(label("Password (optional)", 14f, caption).apply {
                setTypeface(typeface, Typeface.BOLD)
                labelFor = password.id
            })
            space(4)
            addView(inputContainer(password, togglePassword))
            addView(warning)
            addView(failure)
            space(16)
            addView(submit)
        }
        val sheet = MaxWidthColumn(dp(560)).apply {
            addView(ImageView(this@MainActivity).apply {
                setImageResource(R.drawable.harbor)
                (drawable as? BitmapDrawable)?.isFilterBitmap = false
                adjustViewBounds = true
                maxHeight = dp(220)
                scaleType = ImageView.ScaleType.FIT_CENTER
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, -1, -2)
            addView(form, -1, -2)
        }
        val content = column().apply {
            gravity = Gravity.CENTER_HORIZONTAL
            addView(sheet, -1, -2)
        }
        root.addView(ScrollView(this).apply {
            isFillViewport = true
            overScrollMode = View.OVER_SCROLL_IF_CONTENT_SCROLLS
            addView(content, -1, -2)
        }, -1, -1)
    }

    @Suppress("DEPRECATION")
    private fun scan() {
        val options = ScanOptions()
            .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
            .setPrompt("Scan the daemon pairing QR code")
            .setBeepEnabled(false)
            .setOrientationLocked(false)
        startActivityForResult(options.createScanIntent(this), SCAN_REQUEST)
    }

    @Deprecated("Used by the QR scanner and image picker")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == PHOTO_REQUEST) {
            if (resultCode == RESULT_OK) data?.data?.let(::readPhoto)
            return
        }
        if (requestCode != SCAN_REQUEST) {
            super.onActivityResult(requestCode, resultCode, data)
            return
        }
        if (resultCode != RESULT_OK || data == null) return
        val link = ScanIntentResult.parseActivityResult(resultCode, data).contents ?: return
        if (exchange("connection_info", link) == null) {
            showAddressError("That QR code is not a valid daemon pairing link.")
            return
        }
        endpointInput?.setText(link)
    }

    private fun showAddressError(message: String) {
        loginFailure?.visibility = View.GONE
        addressError.visibility = View.VISIBLE
        addressError.text = message
    }

    private fun decodeQrPixels(width: Int, height: Int, pixels: IntArray): String? {
        val reader = QRCodeReader()
        val hints = mapOf(DecodeHintType.TRY_HARDER to true)
        val gray = RGBLuminanceSource(width, height, pixels)
        val candidates = listOf(
            HybridBinarizer(gray),
            GlobalHistogramBinarizer(gray),
            HybridBinarizer(gray.invert()),
            GlobalHistogramBinarizer(gray.invert()),
        )
        for (binarizer in candidates) {
            reader.reset()
            val decoded = runCatching { reader.decode(BinaryBitmap(binarizer), hints).text }.getOrNull()
            if (decoded != null) return decoded
        }
        return null
    }

    private fun readPhoto(uri: android.net.Uri) {
        val field = endpointInput ?: return
        val button = photoButton
        button?.isEnabled = false
        button?.alpha = 0.5f
        button?.contentDescription = "Reading QR image"
        (button as? Button)?.text = "Reading image…"
        val previousAddress = field.text.toString()
        Thread {
            val link = runCatching {
                val source = ImageDecoder.createSource(contentResolver, uri)
                val bitmap = ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    decoder.setTargetSampleSize((maxOf(info.size.width, info.size.height) / 1600).coerceAtLeast(1))
                }
                val width = bitmap.width
                val height = bitmap.height
                val pixels = IntArray(width * height)
                bitmap.getPixels(pixels, 0, width, 0, 0, width, height)
                bitmap.recycle()
                decodeQrPixels(width, height, pixels)
            }.getOrNull()
            runOnUiThread {
                button?.isEnabled = true
                button?.alpha = 1f
                button?.contentDescription = "Choose QR image"
                (button as? Button)?.text = "Choose QR image"
                if (isDestroyed || endpointInput !== field || field.text.toString() != previousAddress) return@runOnUiThread
                if (link == null || exchange("connection_info", link) == null) {
                    showAddressError("No pairing code found. Choose a clearer image or paste the pairing link.")
                } else {
                    field.setText(link)
                }
            }
        }.start()
    }

    private fun isLocal(host: String): Boolean {
        val address = host.lowercase().removeSurrounding("[", "]")
        return address.endsWith(".local") || address.endsWith(".lan") ||
            address.startsWith("10.") || address.startsWith("192.168.") ||
            (address.startsWith("172.") && address.split('.').getOrNull(1)?.toIntOrNull() in 16..31) ||
            (address.contains(':') && listOf("fc", "fd", "fe80:").any { address.startsWith(it) })
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        if (code == 1) {
            if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) afterPermission?.invoke()
            else if (screen == Screen.LOGIN) showAddressError("Allow local network access to connect to this host.")
            else login("Allow local network access to connect to this host.")
            afterPermission = null
        }
    }

    private fun loginPending(host: String = "", viaRelay: Boolean = false) {
        screen = Screen.CONNECTING
        clearTransientRefs()
        ViewCompat.requestApplyInsets(root)
        root.removeAllViews()
        val container = column().apply {
            gravity = Gravity.CENTER
            setPadding(dp(24), dp(24), dp(24), dp(24))
            addView(ProgressBar(this@MainActivity).apply {
                isIndeterminate = true
                indeterminateTintList = ColorStateList.valueOf(peach)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, dp(44), dp(44))
            space(16)
            addView(label("Connecting…", 24f).apply {
                setTypeface(typeface, Typeface.BOLD)
                gravity = Gravity.CENTER
                isAccessibilityHeading = true
                accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            })
            val subtitle = when {
                host.isNotEmpty() && viaRelay -> "Connecting via relay ($host)"
                host.isNotEmpty() -> "Connecting to $host"
                else -> "Establishing encrypted session…"
            }
            addView(label(subtitle, 14f, caption).apply {
                gravity = Gravity.CENTER
            })
            space(24)
            addView(pillButton("Cancel", minHeightDp = 48) {
                exchange("disconnect")
                login()
            }.apply {
                contentDescription = "Cancel connection"
                setPadding(dp(28), dp(10), dp(28), dp(10))
            })
        }
        root.fill(container)
    }

    private fun directory() {
        screen = Screen.DIRECTORY
        clearTransientRefs()
        selected = ""
        ViewCompat.requestApplyInsets(root)
        root.removeAllViews()
        root.requestFocus()
        root.addView(row().apply {
            setPadding(0, dp(2), 0, dp(10))
            fill(label("Agents", 28f).apply {
                setTypeface(typeface, Typeface.BOLD)
                isAccessibilityHeading = true
            })
            addView(pillButton("Disconnect") {
                exchange("disconnect")
                drafts.clear()
                query = ""
                login()
            })
        })
        val search = SearchView(this).apply {
            val searchBox = this
            isIconified = false
            queryHint = "Search agents and projects"
            contentDescription = "Search agents and projects"
            minimumHeight = dp(48)
            background = surface(surfaceColor, borderIdle, radiusDp = 14)
            setPadding(dp(4), dp(2), dp(4), dp(2))
            val plateId = resources.getIdentifier("android:id/search_plate", null, null)
            if (plateId != 0) findViewById<View>(plateId)?.background = null
            val magId = resources.getIdentifier("android:id/search_mag_icon", null, null)
            if (magId != 0) findViewById<ImageView>(magId)?.imageTintList = ColorStateList.valueOf(caption)
            val closeId = resources.getIdentifier("android:id/search_close_btn", null, null)
            if (closeId != 0) findViewById<ImageView>(closeId)?.apply {
                imageTintList = ColorStateList.valueOf(caption)
                minimumWidth = dp(48)
                minimumHeight = dp(48)
            }
            val textId = resources.getIdentifier("android:id/search_src_text", null, null)
            if (textId != 0) findViewById<EditText>(textId)?.apply {
                setTextColor(textPrimary)
                setHintTextColor(caption)
            }
            setOnQueryTextFocusChangeListener { _, hasFocus ->
                searchBox.background = surface(surfaceColor, if (hasFocus) peach else borderIdle, radiusDp = 14)
            }
            setQuery(this@MainActivity.query, false)
            clearFocus()
            setOnQueryTextListener(object : SearchView.OnQueryTextListener {
                override fun onQueryTextSubmit(text: String) = false
                override fun onQueryTextChange(text: String): Boolean {
                    this@MainActivity.query = text
                    showAgents()
                    return true
                }
            })
        }
        searchView = search
        root.addView(search)
        root.space(12)
        list = ListView(this).apply {
            divider = ColorDrawable(Color.TRANSPARENT)
            dividerHeight = dp(10)
            selector = ColorDrawable(Color.TRANSPARENT)
            clipToPadding = false
            setPadding(0, dp(2), 0, dp(8))
        }
        root.fill(list)
        showAgents()
    }

    private class Rows(
        val entries: List<JSONObject>,
        val clickable: Boolean = true,
        val render: (JSONObject) -> View,
    ) : BaseAdapter() {
        override fun getCount() = entries.size
        override fun getItem(index: Int) = entries[index]
        override fun getItemId(index: Int) = index.toLong()
        override fun areAllItemsEnabled() = clickable
        override fun isEnabled(position: Int) = clickable
        override fun getView(index: Int, recycled: View?, parent: ViewGroup) = render(entries[index])
    }

    private fun entries(key: String) = snapshot.optJSONArray(key)?.let { array ->
        List(array.length()) { array.getJSONObject(it) }
    }.orEmpty()

    private fun statusBadge(status: String): LinearLayout {
        val (text, color) = formatStatus(status)
        return row().apply {
            addView(statusDot(color))
            addView(Space(this@MainActivity), dp(6), 1)
            addView(label(text, 13f, color).apply {
                setTypeface(typeface, Typeface.BOLD)
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                setPadding(0, 0, 0, 0)
            })
        }
    }

    private fun showAgents() {
        val allAgents = entries("agents")
        val agentsLoading = snapshot.optBoolean("agents_loading", false)
        val agents = allAgents.filter {
            it.getString("title").contains(query, true) || it.getString("project").contains(query, true)
        }
        val first = list.firstVisiblePosition
        val offset = list.getChildAt(0)?.top ?: 0
        if (agentsLoading && allAgents.isEmpty()) {
            list.adapter = Rows(listOf(JSONObject()), clickable = false) {
                column().apply {
                    gravity = Gravity.CENTER
                    setPadding(dp(24), dp(48), dp(24), dp(48))
                    addView(ProgressBar(this@MainActivity).apply {
                        isIndeterminate = true
                        indeterminateTintList = ColorStateList.valueOf(peach)
                        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                    }, dp(32), dp(32))
                    space(12)
                    addView(label("Loading agents…", 16f, caption).apply {
                        gravity = Gravity.CENTER
                    })
                }
            }
            list.onItemClickListener = null
            return
        }
        if (agents.isEmpty()) {
            val filtered = query.isNotBlank()
            val emptyTitle = if (filtered) "No matching agents" else "No active agents"
            val emptyDetail = if (filtered) {
                "Try a different agent title or project name."
            } else {
                "Start an agent on your host to see it here."
            }
            list.adapter = Rows(listOf(JSONObject()), clickable = false) {
                column().apply {
                    gravity = Gravity.CENTER
                    setPadding(dp(24), dp(48), dp(24), dp(48))
                    addView(label(emptyTitle, 17f, textPrimary).apply {
                        setTypeface(typeface, Typeface.BOLD)
                        gravity = Gravity.CENTER
                    })
                    addView(label(emptyDetail, 14f, caption).apply {
                        gravity = Gravity.CENTER
                    })
                    if (filtered) {
                        space(14)
                        addView(pillButton("Clear search") {
                            searchView?.setQuery("", false)
                            searchView?.clearFocus()
                        })
                    }
                }
            }
            list.onItemClickListener = null
            return
        }
        list.adapter = Rows(agents) { agent ->
            column().apply {
                background = rippleSurface(surfaceColor, borderSubtle, radiusDp = 14)
                minimumHeight = dp(64)
                setPadding(dp(16), dp(14), dp(16), dp(14))
                addView(label(agent.getString("title"), 17f).apply {
                    setTypeface(typeface, Typeface.BOLD)
                    maxLines = 2
                    ellipsize = TextUtils.TruncateAt.END
                    setPadding(0, 0, 0, dp(6))
                })
                addView(row().apply {
                    fill(label(agent.getString("project"), 13f, caption).apply {
                        maxLines = 1
                        ellipsize = TextUtils.TruncateAt.END
                        setPadding(0, 0, dp(10), 0)
                    })
                    addView(statusBadge(agent.getString("status")))
                })
            }
        }
        list.setSelectionFromTop(first, offset)
        list.setOnItemClickListener { _, _, position, _ -> conversation(agents[position]) }
    }

    private fun updateSendState() {
        val isSending = sending.isNotEmpty()
        val enabled = !isSending && composer.text.toString().isNotBlank()
        send.text = if (isSending) "Sending…" else "Send"
        send.contentDescription = if (isSending) "Sending message" else "Send message"
        send.isEnabled = enabled
        send.alpha = if (enabled) 1f else 0.45f
    }

    private fun agentSubtitle(agent: JSONObject): Pair<String, Int> {
        val (status, color) = formatStatus(agent.optString("status", ""))
        val project = agent.optString("project", "")
        return (if (project.isEmpty()) status else "$status · $project") to color
    }

    private fun conversation(agent: JSONObject) {
        screen = Screen.CONVERSATION
        clearTransientRefs()
        selected = agent.getString("id")
        previousLines = ""
        ViewCompat.requestApplyInsets(root)
        root.removeAllViews()
        val titleView = label(agent.getString("title"), 17f).apply {
            setTypeface(typeface, Typeface.BOLD)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            isAccessibilityHeading = true
            setPadding(0, 0, 0, dp(2))
        }
        val (subtitleText, subtitleColor) = agentSubtitle(agent)
        val dotView = statusDot(subtitleColor, sizeDp = 7)
        val subtitleView = label(subtitleText, 12f, caption).apply {
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, 0, 0, 0)
        }
        conversationTitle = titleView
        conversationStatusDot = dotView
        conversationSubtitle = subtitleView
        root.addView(row().apply {
            setPadding(0, 0, 0, dp(10))
            addView(pillButton("‹ Agents") { back() }.apply {
                contentDescription = "Back to agents"
            })
            addView(Space(this@MainActivity), dp(12), 1)
            fill(column().apply {
                addView(titleView)
                addView(row().apply {
                    addView(dotView)
                    addView(Space(this@MainActivity), dp(6), 1)
                    fill(subtitleView)
                })
            })
        })
        root.addView(dividerView())
        list = ListView(this).apply {
            divider = ColorDrawable(Color.TRANSPARENT)
            dividerHeight = dp(8)
            selector = ColorDrawable(Color.TRANSPARENT)
            transcriptMode = AbsListView.TRANSCRIPT_MODE_NORMAL
            clipToPadding = false
            setPadding(0, dp(10), 0, dp(10))
        }
        root.fill(list)
        notice = label("Loading…", 14f, caption).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(14), dp(10), dp(14), dp(10))
            setLineSpacing(dp(2).toFloat(), 1.1f)
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply {
                topMargin = dp(4)
                bottomMargin = dp(8)
            }
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        root.addView(notice)
        root.addView(dividerView())
        composer = EditText(this).apply {
            hint = "Message"
            inputType = InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_FLAG_CAP_SENTENCES or
                InputType.TYPE_TEXT_FLAG_MULTI_LINE
            maxLines = 6
            setTextColor(textPrimary)
            setHintTextColor(caption)
            textSize = 15f
            minHeight = dp(48)
            setPadding(dp(14), dp(10), dp(14), dp(10))
            background = StateListDrawable().apply {
                addState(intArrayOf(android.R.attr.state_focused), surface(surfaceColor, peach, radiusDp = 14))
                addState(intArrayOf(), surface(surfaceColor, borderIdle, radiusDp = 14))
            }
            setText(drafts[selected])
        }
        send = pillButton("Send", primary = true, minHeightDp = 48) {
            val text = composer.text.toString()
            if (text.isNotBlank()) {
                sending = selected
                exchange("send", selected, text)
                composer.isEnabled = false
                updateSendState()
            }
        }
        composer.doAfterTextChanged { updateSendState() }
        updateSendState()
        root.addView(row().apply {
            gravity = Gravity.BOTTOM
            setPadding(0, dp(10), 0, 0)
            fill(composer)
            addView(Space(this@MainActivity), dp(8), 1)
            addView(send)
        })
        exchange("open", selected)
    }

    private fun update(next: JSONObject) {
        val old = snapshot
        snapshot = next
        val error = next.optString("error", "")
        if (!next.optBoolean("connected", false)) {
            if (selected.isNotEmpty()) drafts[selected] = composer.text.toString()
            login(error)
            return
        }
        if (next.optString("accepted", "") != old.optString("accepted", "")) {
            drafts.remove(sending)
            if (sending.isNotEmpty() && sending == selected) composer.text.clear()
            sending = ""
        } else if (next.optString("rejected", "") != old.optString("rejected", "") ||
            (error.isNotEmpty() && next.optString("pending", "").isEmpty())
        ) {
            sending = ""
        }
        if (!old.optBoolean("connected", false)) directory()
        else if (selected.isEmpty()) showAgents()
        else if (next.optString("selected", "") == selected) {
            entries("agents").firstOrNull { it.getString("id") == selected }?.let { agent ->
                conversationTitle?.text = agent.getString("title")
                val (subtitleText, subtitleColor) = agentSubtitle(agent)
                conversationSubtitle?.text = subtitleText
                conversationStatusDot?.background = GradientDrawable().apply {
                    shape = GradientDrawable.OVAL
                    setColor(subtitleColor)
                }
            }
            composer.isEnabled = sending != selected
            updateSendState()
            val lines = entries("lines")
            val hasError = error.isNotEmpty()
            notice.text = when {
                hasError -> error
                next.optBoolean("loading", false) -> "Loading…"
                lines.isEmpty() -> "No messages yet"
                else -> ""
            }
            if (hasError) {
                notice.gravity = Gravity.START
                notice.setTextColor(errorColor)
                notice.background = surface(errorBg, borderError, radiusDp = 12)
            } else {
                notice.gravity = Gravity.CENTER_HORIZONTAL
                notice.setTextColor(caption)
                notice.background = null
            }
            notice.visibility = if (notice.text.isEmpty()) View.GONE else View.VISIBLE
            val content = next.optJSONArray("lines")?.toString().orEmpty()
            if (content == previousLines) return
            previousLines = content
            val follow = !list.canScrollVertically(1)
            val first = list.firstVisiblePosition
            val offset = list.getChildAt(0)?.top ?: 0
            list.adapter = Rows(lines, clickable = false) { line ->
                val role = line.getString("role")
                val style = when (role) {
                    "You" -> LineStyle(surfaceUser, borderUser, peach, textPrimary, 15f)
                    "Error" -> LineStyle(errorBg, borderError, errorColor, errorColor, 14f)
                    "Tool" -> LineStyle(surfaceTool, borderSubtle, caption, caption, 13f, monospace = true)
                    "Notice" -> LineStyle(surfaceTool, borderSubtle, statusRunning, caption, 14f)
                    else -> LineStyle(surfaceColor, borderSubtle, caption, textPrimary, 15f)
                }
                column().apply {
                    background = surface(style.bg, style.border, radiusDp = 12)
                    setPadding(dp(14), dp(10), dp(14), dp(10))
                    addView(label(role, 12f, style.roleColor).apply {
                        setTypeface(typeface, Typeface.BOLD)
                        setPadding(0, 0, 0, dp(4))
                    })
                    addView(label(line.getString("text"), style.bodySize, style.textColor).apply {
                        if (style.monospace) typeface = Typeface.MONOSPACE
                        setLineSpacing(dp(2).toFloat(), 1.12f)
                        setPadding(0, 0, 0, 0)
                        setTextIsSelectable(true)
                    })
                }
            }
            if (follow) list.post { list.setSelection(lines.lastIndex.coerceAtLeast(0)) }
            else list.setSelectionFromTop(first, offset)
        }
    }
}
