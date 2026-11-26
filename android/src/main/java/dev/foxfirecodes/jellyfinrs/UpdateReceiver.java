package dev.foxfirecodes.jellyfinrs;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.widget.Toast;

public final class UpdateReceiver extends BroadcastReceiver {
    @Override public void onReceive(Context context, Intent result) {
        int status = result.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = result.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirm != null) {
                confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                context.startActivity(confirm);
                return;
            }
        }
        if (status != PackageInstaller.STATUS_SUCCESS) {
            String message = status == PackageInstaller.STATUS_FAILURE_ABORTED
                ? "Update canceled" : "Android couldn't install the update";
            Toast.makeText(context, message, Toast.LENGTH_LONG).show();
        }
    }
}
