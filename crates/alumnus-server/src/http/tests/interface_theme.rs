use super::*;
use alumnus_sync_protocol::{
    InterfaceColor, InterfacePalette, InterfacePaletteBase, InterfaceTheme, InterfaceThemeExchange,
    InterfaceThemeSettings,
};

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn devices_exchange_an_account_theme_without_overwriting_it_on_first_sync(pool: PgPool) {
    let fixture = setup(pool, std::convert::identity).await;
    let account = token(&fixture.key, "account", AUDIENCE);
    let other_account = token(&fixture.key, "other-account", AUDIENCE);
    let mut custom = InterfaceThemeExchange {
        settings: InterfaceThemeSettings {
            theme: InterfaceTheme::Custom,
            palette: Some(InterfacePalette {
                base: InterfacePaletteBase::Light,
                colors: [(InterfaceColor::Accent, 0x264b79)].into(),
            }),
        },
        publish: false,
    };
    let mut second_device = InterfaceThemeExchange {
        settings: InterfaceThemeSettings::default(),
        publish: false,
    };
    assert!(
        fixture
            .api
            .exchange_interface_theme("invalid token", &custom)
            .await
            .unwrap_err()
            .is_unauthorized()
    );
    assert_eq!(
        fixture
            .api
            .exchange_interface_theme(&account, &custom)
            .await
            .unwrap(),
        custom.settings,
    );
    assert_eq!(
        fixture
            .api
            .exchange_interface_theme(&account, &second_device)
            .await
            .unwrap(),
        custom.settings,
    );
    assert_eq!(
        fixture
            .api
            .exchange_interface_theme(&other_account, &second_device)
            .await
            .unwrap(),
        second_device.settings,
    );

    second_device.publish = true;
    second_device.settings.theme = InterfaceTheme::Dark;
    fixture
        .api
        .exchange_interface_theme(&account, &second_device)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .api
            .exchange_interface_theme(&account, &custom)
            .await
            .unwrap(),
        second_device.settings,
    );

    custom.publish = true;
    custom
        .settings
        .palette
        .as_mut()
        .unwrap()
        .colors
        .insert(InterfaceColor::Accent, 0x100_0000);
    assert_eq!(
        fixture
            .api
            .exchange_interface_theme(&account, &custom)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::InvalidRequest),
    );
}
