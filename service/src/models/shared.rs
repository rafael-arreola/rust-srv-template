use std::fmt;

use serde::{Deserialize, Serialize};

use engine::{AppError, AppResult};

/// Moneda de curso legal (ISO 4217).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Currency {
    Mxn,
    Cop,
    Pen,
    Clp,
}

impl Currency {
    /// Devuelve el código ISO 4217 en mayúsculas.
    pub fn code(self) -> &'static str {
        match self {
            Self::Mxn => "MXN",
            Self::Cop => "COP",
            Self::Pen => "PEN",
            Self::Clp => "CLP",
        }
    }

    /// Devuelve la cantidad de decimales de la unidad menor (`0` para `CLP`, `2` para el resto).
    pub fn minor_unit_digits(self) -> u32 {
        match self {
            Self::Mxn | Self::Cop | Self::Pen => 2,
            Self::Clp => 0,
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Importe monetario en unidades menores con aritmética comprobada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    amount: i64,
    currency: Currency,
}

impl Money {
    /// Crea un importe a partir de unidades menores (centavos o pesos enteros según `currency`).
    pub fn new(amount: i64, currency: Currency) -> Self {
        Self { amount, currency }
    }

    /// Crea un importe nulo en la moneda indicada.
    pub fn zero(currency: Currency) -> Self {
        Self { amount: 0, currency }
    }

    /// Devuelve el valor entero en unidades menores.
    pub fn amount(self) -> i64 {
        self.amount
    }

    /// Devuelve la moneda asociada al importe.
    pub fn currency(self) -> Currency {
        self.currency
    }

    /// Indica si el importe es estrictamente mayor que cero.
    pub fn is_positive(self) -> bool {
        self.amount > 0
    }

    /// Suma dos importes exigiendo la misma moneda y evitando desbordamiento.
    ///
    /// # Errores
    /// Retorna `AppError::business_rule` (`422`) si las monedas difieren o ocurre overflow.
    pub fn checked_add(self, other: Money) -> AppResult<Money> {
        if self.currency != other.currency {
            return Err(AppError::business_rule(format!(
                "cannot add amounts in different currencies ({} and {})",
                self.currency, other.currency
            )));
        }
        let amount = self
            .amount
            .checked_add(other.amount)
            .ok_or_else(|| AppError::business_rule("monetary amount overflow"))?;
        Ok(Money { amount, currency: self.currency })
    }

    /// Multiplica el importe por un entero sin signo verificando overflow.
    ///
    /// # Errores
    /// Retorna `AppError::business_rule` (`422`) ante desbordamiento numérico.
    pub fn checked_mul(self, factor: u32) -> AppResult<Money> {
        let amount = self
            .amount
            .checked_mul(i64::from(factor))
            .ok_or_else(|| AppError::business_rule("monetary amount overflow"))?;
        Ok(Money { amount, currency: self.currency })
    }

    /// Suma una secuencia de importes; devuelve `Ok(None)` si el iterador está vacío.
    ///
    /// # Errores
    /// Propaga `AppError::business_rule` (`422`) si hay mezcla de monedas u overflow.
    pub fn try_sum<I>(items: I) -> AppResult<Option<Money>>
    where
        I: IntoIterator<Item = Money>,
    {
        let mut total: Option<Money> = None;
        for item in items {
            total = Some(match total {
                Some(accumulated) => accumulated.checked_add(item)?,
                None => item,
            });
        }
        Ok(total)
    }
}

/// País de operación del negocio (ISO 3166-1 alpha-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Country {
    Mx,
    Co,
    Pe,
    Cl,
}

impl Country {
    /// Países soportados por el servicio.
    pub const SUPPORTED: [Country; 4] = [Country::Mx, Country::Co, Country::Pe, Country::Cl];

    /// Devuelve el código ISO 3166-1 alpha-2 en mayúsculas.
    pub fn code(self) -> &'static str {
        match self {
            Self::Mx => "MX",
            Self::Co => "CO",
            Self::Pe => "PE",
            Self::Cl => "CL",
        }
    }

    /// Devuelve la moneda de curso legal asociada al país.
    pub fn currency(self) -> Currency {
        match self {
            Self::Mx => Currency::Mxn,
            Self::Co => Currency::Cop,
            Self::Pe => Currency::Pen,
            Self::Cl => Currency::Clp,
        }
    }
}

impl fmt::Display for Country {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl TryFrom<&str> for Country {
    type Error = AppError;

    fn try_from(code: &str) -> Result<Self, Self::Error> {
        Self::SUPPORTED.into_iter().find(|country| country.code() == code).ok_or_else(|| {
            AppError::invalid(
                "country",
                format!(
                    "unsupported country code '{code}'; expected one of {}",
                    Self::SUPPORTED.map(Country::code).join(", ")
                ),
            )
        })
    }
}

const GRAMS_PER_KILOGRAM: f64 = 1000.0;

/// Magnitud física de peso expresada en kilogramos con resolución de 1 gramo (`0.001 kg`),
/// encapsulando el uso de `f64` dentro de un objeto de valor validado en `models/`.
#[derive(Debug, Clone, Copy, Default, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Kilograms(f64);

impl Kilograms {
    /// Valida y redondea `kilograms` a resolución de `0.001 kg`.
    ///
    /// # Errores
    /// Retorna `AppError::invalid` (`400`) si el valor es negativo, `NaN` o infinito.
    pub fn try_new(kilograms: f64) -> AppResult<Self> {
        if !kilograms.is_finite() || kilograms < 0.0 {
            return Err(AppError::invalid("weight", "weight must be a finite non-negative number"));
        }
        Ok(Self((kilograms * GRAMS_PER_KILOGRAM).round() / GRAMS_PER_KILOGRAM))
    }

    /// Convierte gramos enteros a `Kilograms`.
    pub fn from_grams(grams: u32) -> Self {
        let raw = f64::from(grams) / GRAMS_PER_KILOGRAM;
        Self((raw * GRAMS_PER_KILOGRAM).round() / GRAMS_PER_KILOGRAM)
    }

    /// Devuelve el peso numérico en kilogramos.
    #[inline]
    pub fn value(self) -> f64 {
        self.0
    }

    /// Suma dos pesos manteniendo la validación de finitud y redondeo a gramos.
    pub fn checked_add(self, other: Self) -> AppResult<Self> {
        Self::try_new(self.0 + other.0)
    }
}
