// Registers the DSM desktop app: a resizable window showing our page in an
// iframe. The page itself is a plain web app (index.html) talking to api.cgi.
Ext.namespace("SYNO.SDS.tesseract4dsm");

Ext.define("SYNO.SDS.tesseract4dsm.Application", {
    extend: "SYNO.SDS.AppInstance",
    appWindowName: "SYNO.SDS.tesseract4dsm.MainWindow",
    constructor: function () {
        this.callParent(arguments);
    }
});

Ext.define("SYNO.SDS.tesseract4dsm.MainWindow", {
    extend: "SYNO.SDS.AppWindow",
    constructor: function (config) {
        this.appInstance = config.appInstance;
        this.callParent([Ext.apply({
            layout: "fit",
            resizable: true,
            maximizable: true,
            minimizable: true,
            // There is no help page; without this DSM shows a dead "?" button.
            showHelp: false,
            cls: "syno-app-win",
            width: 960,
            height: 640,
            // The timestamp avoids a stale cached page after an upgrade.
            html: '<iframe src="webman/3rdparty/tesseract4dsm/index.html?_ts=' + Date.now() +
                '" style="width:100%;height:100%;border:none;margin:0"></iframe>'
        }, config)]);
    }
});
